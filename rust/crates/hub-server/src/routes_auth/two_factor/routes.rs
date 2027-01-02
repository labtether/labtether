//! Routes for a person's own two-factor sign-in, the second step of a sign-in, and the
//! reset by an admin.

use std::sync::Arc;

use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use labtether_client_core::two_factor::{RecoveryCodes, TwoFactorSetup, TwoFactorStatus};
use labtether_hub_core::auth::{UserRecord, Verified, totp};
use labtether_hub_db::unix_now;
use serde::Deserialize;
use serde_json::json;

use super::{CodeRefused, CodeUsed, SETUP_TTL, already_on, start_again, unavailable, unused};
use crate::http_util::{ApiError, no_store_json, read_json_body};
use crate::routes_auth::sessions::{Person, end_sessions, person};
use crate::routes_auth::{AuthApiState, MAX_REQUEST_BYTES, require_admin, start_session};
use crate::sign_in_limit::Client;

#[derive(Deserialize)]
pub(in crate::routes_auth) struct SecondStep {
    challenge_token: String,
    code: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Typed {
    password: String,
    code: String,
}

async fn typed(body: Body) -> Result<Typed, ApiError> {
    read_json_body(body, MAX_REQUEST_BYTES).await
}

/// `POST /api/v2/auth/login/2fa`
pub(in crate::routes_auth) async fn end_sign_in(
    State(state): State<AuthApiState>,
    client: Client,
    body: Body,
) -> Result<Response, ApiError> {
    let step: SecondStep = read_json_body(body, MAX_REQUEST_BYTES).await?;
    let desk = &state.two_factor;
    let user_id = desk
        .challenged(&step.challenge_token)
        .ok_or_else(start_again)?;
    let user = state.accounts.service().user(&user_id);
    let user = user.map_err(unavailable)?;
    match check_code(&state, client, &user, &step.code).await {
        Ok(used) => {
            let _changes = state.accounts.hold_changes().await;
            // Gone when somebody changed the password while the code was checked.
            desk.challenged(&step.challenge_token)
                .ok_or_else(start_again)?;
            desk.end_challenge(&step.challenge_token);
            let detail = match used {
                CodeUsed::App => "With a two-factor code.".to_owned(),
                CodeUsed::Recovery { left } => {
                    format!("With a recovery code. {left} left.")
                }
            };
            start_session(&state, &user_id, &detail).await
        }
        Err(refused) => {
            if matches!(refused, CodeRefused::Wrong | CodeRefused::Used) {
                desk.count_wrong_code(&step.challenge_token);
            }
            Err(ApiError::from(refused).with_no_store())
        }
    }
}

/// Checks a code of `user` and counts a wrong one.
async fn check_code(
    state: &AuthApiState,
    client: Client,
    user: &UserRecord,
    code: &str,
) -> Result<CodeUsed, CodeRefused> {
    let tried = state
        .limit
        .code(client, &user.id)
        .map_err(CodeRefused::Hub)?;
    let pg = state.pg.as_deref();
    let result = state
        .two_factor
        .accept(&state.accounts, pg, &user.id, code)
        .await;
    match &result {
        Ok(_) => tried.right(),
        Err(CodeRefused::Hub(_)) => {}
        Err(_) => state.limit.wrong_code(tried, &user.username).await,
    }
    result
}

/// Checks the password of somebody who is already signed in.
pub(in crate::routes_auth) async fn check_password(
    state: &AuthApiState,
    client: Client,
    user: &UserRecord,
    password: String,
) -> Result<Verified, ApiError> {
    let tried = state.limit.password(client, &user.username)?;
    let auth = Arc::clone(&state.auth);
    let username = user.username.clone();
    let right = tokio::task::spawn_blocking(move || {
        let auth = auth.read().ok()?;
        auth.verify_password(&username, &password).ok()
    });
    if let Ok(Some(known)) = right.await {
        tried.right();
        return Ok(known);
    }
    state.limit.wrong_password(tried, &user.username).await;
    Err(ApiError::forbidden("This password is wrong.").with_code("wrong_password"))
}

/// `GET /api/v2/auth/2fa`
pub(in crate::routes_auth) async fn state_of_mine(
    State(state): State<AuthApiState>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let Person { user, .. } = person(&state, &headers)?;
    let auth = state.accounts.service();
    let row = auth.two_factor(&user.id);
    let answer = TwoFactorStatus {
        enabled: row.is_some(),
        enabled_unix: row.as_ref().map(|row| row.enabled_unix),
        recovery_codes_left: row.as_ref().map_or(0, unused),
        single_sign_on: auth.uses_sso(&user.id),
        has_password: auth.has_password(&user.id),
    };
    Ok(no_store_json(StatusCode::OK, answer))
}

/// `POST /api/v2/auth/2fa/setup`. Needs the password, so that a session somebody left open
/// cannot be used to lock its owner out.
pub(in crate::routes_auth) async fn set_up(
    State(state): State<AuthApiState>,
    client: Client,
    headers: HeaderMap,
    body: Body,
) -> Result<Response, ApiError> {
    let Person { user, .. } = person(&state, &headers)?;
    let typed = typed(body).await?;
    if state.accounts.service().uses_sso(&user.id) {
        return Err(ApiError::conflict(
            "This account signs in with single sign-on. Set up two-factor sign-in at the provider.",
        ));
    }
    if state.accounts.service().uses_two_factor(&user.id) {
        return Err(already_on());
    }
    check_password(&state, client, &user, typed.password).await?;
    let key = totp::new_key().map_err(unavailable)?;
    // Say now that the key cannot be kept, not after the app has it.
    let sealed = state
        .two_factor
        .key
        .get()
        .seal("two-factor-check", &user.id, &key);
    sealed.map_err(ApiError::conflict)?;
    state.two_factor.begin_setup(&user.id, &key);
    let answer = TwoFactorSetup {
        uri: totp::app_uri(&user.username, &key),
        secret: key,
        expires_unix: unix_now().saturating_add(SETUP_TTL.as_secs().cast_signed()),
    };
    Ok(no_store_json(StatusCode::OK, answer))
}

/// `POST /api/v2/auth/2fa/verify`
pub(in crate::routes_auth) async fn turn_on(
    State(state): State<AuthApiState>,
    client: Client,
    headers: HeaderMap,
    body: Body,
) -> Result<Response, ApiError> {
    let Person { user, session } = person(&state, &headers)?;
    let typed = typed(body).await?;
    let tried = state.limit.code(client, &user.id)?;
    let pg = state.pg.as_deref();
    let desk = &state.two_factor;
    let result = desk
        .turn_on(&state.accounts, pg, &user.id, &typed.code)
        .await;
    let recovery_codes = match result {
        Ok(codes) => codes,
        Err(refused) => {
            if matches!(refused, CodeRefused::Wrong) {
                state.limit.wrong_code(tried, &user.username).await;
            }
            return Err(refused.into());
        }
    };
    tried.right();
    let audit = state.accounts.audit();
    audit
        .record("auth.2fa.enabled", &user.id, "applied", &user.username)
        .await;
    // The change stands even when this fails, and the codes are shown only now.
    if let Err(err) = end_sessions(&state, &user.id, Some(&session)).await {
        eprintln!(
            "labtether-hub: other sessions still open after a two-factor change: {}",
            err.message()
        );
    }
    Ok(no_store_json(
        StatusCode::OK,
        RecoveryCodes { recovery_codes },
    ))
}

/// `DELETE /api/v2/auth/2fa`
pub(in crate::routes_auth) async fn turn_off(
    State(state): State<AuthApiState>,
    client: Client,
    headers: HeaderMap,
    body: Body,
) -> Result<Response, ApiError> {
    let Person { user, session } = person(&state, &headers)?;
    let typed = typed(body).await?;
    need_two_factor(&state, &user)?;
    check_password(&state, client, &user, typed.password).await?;
    check_code(&state, client, &user, &typed.code).await?;
    let pg = state.pg.as_deref();
    let desk = &state.two_factor;
    desk.remove(&state.accounts, pg, &user.id).await?;
    let audit = state.accounts.audit();
    audit
        .record("auth.2fa.disabled", &user.id, "applied", &user.username)
        .await;
    end_sessions(&state, &user.id, Some(&session)).await?;
    Ok(no_store_json(StatusCode::OK, json!({"enabled": false})))
}

/// `POST /api/v2/auth/2fa/recovery-codes`
pub(in crate::routes_auth) async fn new_recovery_codes(
    State(state): State<AuthApiState>,
    client: Client,
    headers: HeaderMap,
    body: Body,
) -> Result<Response, ApiError> {
    let Person { user, .. } = person(&state, &headers)?;
    let typed = typed(body).await?;
    need_two_factor(&state, &user)?;
    check_code(&state, client, &user, &typed.code).await?;
    let pg = state.pg.as_deref();
    let desk = &state.two_factor;
    let codes = desk.replace_recovery_codes(&state.accounts, pg, &user.id);
    let recovery_codes = codes.await?;
    let audit = state.accounts.audit();
    audit
        .record(
            "auth.2fa.recovery_codes",
            &user.id,
            "applied",
            &user.username,
        )
        .await;
    Ok(no_store_json(
        StatusCode::OK,
        RecoveryCodes { recovery_codes },
    ))
}

/// `DELETE /api/v2/users/{id}/2fa`, for a person who lost their app and recovery codes.
pub(in crate::routes_auth) async fn reset_for_user(
    State(state): State<AuthApiState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let admin = require_admin(&state, &headers)?;
    let user = state.accounts.service().user(&id);
    let user = user.map_err(|_| ApiError::not_found("This account does not exist."))?;
    if admin.id == user.id {
        return Err(ApiError::conflict(
            "Turn off your own two-factor sign-in on the Security page, with your password and a code.",
        ));
    }
    if !state.accounts.service().uses_two_factor(&user.id) {
        return Err(ApiError::conflict(format!(
            "Two-factor sign-in is not on for {}.",
            user.username
        )));
    }
    let pg = state.pg.as_deref();
    let desk = &state.two_factor;
    desk.remove(&state.accounts, pg, &user.id).await?;
    let audit = state.accounts.audit();
    audit
        .record("auth.2fa.reset", &user.id, "applied", &user.username)
        .await;
    Ok(no_store_json(StatusCode::OK, json!({"enabled": false})))
}

fn need_two_factor(state: &AuthApiState, user: &UserRecord) -> Result<(), ApiError> {
    if state.accounts.service().uses_two_factor(&user.id) {
        return Ok(());
    }
    Err(ApiError::conflict("Two-factor sign-in is not on."))
}
