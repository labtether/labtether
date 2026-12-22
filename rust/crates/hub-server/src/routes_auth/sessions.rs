//! A person's own sign-ins: list them, and end one or all others.

use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use labtether_client_core::two_factor::SessionSummary;
use labtether_hub_core::auth::UserRecord;
use serde_json::json;

use super::two_factor::{not_saved, unavailable};
use super::{AuthApiState, AuthKind, extract_bearer_strict, require_admin, sha256_hex};
use crate::http_util::{ApiError, no_store_json};
use crate::routes_auth::require_caller;

/// The person behind a session, and the hash of its token.
pub(super) struct Person {
    pub(super) user: UserRecord,
    pub(super) session: String,
}

/// Returns who is signed in. The Hub token and API keys belong to no person's sign-in.
pub(super) fn person(state: &AuthApiState, headers: &HeaderMap) -> Result<Person, ApiError> {
    let caller = require_caller(state, headers)?;
    let token = extract_bearer_strict(headers).filter(|_| caller.kind == AuthKind::Session);
    let token = token.ok_or_else(|| {
        ApiError::forbidden("Sign in with your name and password to do this.").with_no_store()
    })?;
    let user = state.accounts.service().user(&caller.id);
    Ok(Person {
        user: user.map_err(unavailable)?,
        session: sha256_hex(token),
    })
}

/// Names a session without giving away the hash its token is found by.
fn public_id(token_hash: &str) -> String {
    let id = sha256_hex(&format!("session-id:{token_hash}"));
    format!("ses_{}", &id[..24])
}

/// Ends all sessions of a user but `keep`. The database comes first: a session that is only
/// gone from memory works again after a restart.
pub(super) async fn end_sessions(
    state: &AuthApiState,
    user_id: &str,
    keep: Option<&str>,
) -> Result<(), ApiError> {
    if let Some(pg) = &state.pg {
        let revoked = pg.auth.revoke_user_sessions(user_id, keep).await;
        revoked.map_err(|err| not_saved(&err))?;
    }
    let revoked = state.accounts.service().revoke_user_sessions(user_id, keep);
    revoked.map_err(unavailable)
}

/// `GET /api/v2/auth/sessions`
pub(super) async fn list_mine(
    State(state): State<AuthApiState>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let Person { user, session } = person(&state, &headers)?;
    let open = state.accounts.service().list_sessions(&user.id);
    let open = open.map_err(unavailable)?.into_iter();
    let open = open.map(|open| SessionSummary {
        id: public_id(&open.token_hash),
        created_unix: open.created_unix,
        expires_unix: open.expires_unix,
        current: open.token_hash == session,
    });
    Ok(no_store_json(StatusCode::OK, open.collect::<Vec<_>>()))
}

/// `DELETE /api/v2/auth/sessions/{id}`
pub(super) async fn end_mine(
    State(state): State<AuthApiState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let Person { user, .. } = person(&state, &headers)?;
    let open = state.accounts.service().list_sessions(&user.id);
    let mut open = open.map_err(unavailable)?.into_iter();
    let ended = open
        .find(|open| public_id(&open.token_hash) == id)
        .ok_or_else(|| ApiError::not_found("This sign-in has already ended."))?;
    if let Some(pg) = &state.pg {
        let revoked = pg.auth.revoke_session(&ended.token_hash).await;
        revoked.map_err(|err| not_saved(&err))?;
    }
    let revoked = state
        .accounts
        .service()
        .revoke_session_by_hash(&ended.token_hash);
    revoked.map_err(unavailable)?;
    let audit = state.accounts.audit();
    audit
        .record("auth.session.ended", &user.id, "applied", &user.username)
        .await;
    Ok(no_store_json(StatusCode::OK, json!({"revoked": true})))
}

/// `DELETE /api/v2/auth/sessions` ends all but the one that asks.
pub(super) async fn end_my_others(
    State(state): State<AuthApiState>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let Person { user, session } = person(&state, &headers)?;
    end_sessions(&state, &user.id, Some(&session)).await?;
    ended(&state, &user).await
}

/// `DELETE /api/v2/users/{id}/sessions`
pub(super) async fn end_for_user(
    State(state): State<AuthApiState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    require_admin(&state, &headers)?;
    let user = state.accounts.service().user(&id);
    let user = user.map_err(|_| ApiError::not_found("This account does not exist."))?;
    end_sessions(&state, &user.id, None).await?;
    ended(&state, &user).await
}

async fn ended(state: &AuthApiState, user: &UserRecord) -> Result<Response, ApiError> {
    let audit = state.accounts.audit();
    audit
        .record(
            "auth.user.sessions_revoked",
            &user.id,
            "applied",
            &user.username,
        )
        .await;
    Ok(no_store_json(StatusCode::OK, json!({"revoked": true})))
}
