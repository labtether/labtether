//! New passwords: a person's own, and the one an admin gives somebody who forgot theirs.

use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use labtether_hub_core::auth::check_new_password;
use serde::Deserialize;
use serde_json::json;

use super::sessions::{Person, person};
use super::{AuthApiState, MAX_REQUEST_BYTES, require_admin, two_factor};
use crate::access;
use crate::accounts::{AccountError, Accounts};
use crate::edits::finish;
use crate::http_util::{ApiError, no_store_json, read_json_body};
use crate::sign_in_limit::Client;

// No `Debug`: they hold passwords.
#[derive(Default, Deserialize)]
#[serde(default)]
struct OwnPassword {
    current_password: String,
    new_password: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct NewPassword {
    password: String,
}

/// `POST /api/v2/auth/password`. Needs the current password, so that a session somebody left
/// open cannot be used to take the account over.
pub(super) async fn change_mine(
    State(state): State<AuthApiState>,
    client: Client,
    headers: HeaderMap,
    body: Body,
) -> Result<Response, ApiError> {
    let Person { user, session } = person(&state, &headers)?;
    let typed: OwnPassword = read_json_body(body, MAX_REQUEST_BYTES)
        .await
        .map_err(ApiError::with_no_store)?;
    state.accounts.ensure_password_here(&user.id)?;
    // Before the current password, so that a new one that is too short costs no try.
    check_new_password(&typed.new_password)
        .map_err(|why| ApiError::from(AccountError::from(why)).at("new_password"))?;
    let known = two_factor::check_password(&state, client, &user, typed.current_password)
        .await
        .map_err(|refused| refused.with_no_store().at("current_password"))?;
    let hash = Accounts::hash_password(typed.new_password).await?;
    finish(async move {
        let accounts = &state.accounts;
        accounts.change_own_password(&known, hash, &session).await?;
        state.two_factor.forget(&user.id);
        Ok(())
    })
    .await?;
    Ok(no_store_json(StatusCode::OK, json!({"changed": true})))
}

/// `PUT /api/v2/users/{id}/password`
pub(super) async fn set_for_user(
    State(state): State<AuthApiState>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Body,
) -> Result<Response, ApiError> {
    let admin = require_admin(&state, &headers)?;
    let typed: NewPassword = read_json_body(body, MAX_REQUEST_BYTES)
        .await
        .map_err(ApiError::with_no_store)?;
    // An API key has the id of its owner, so it cannot change the owner's password either.
    if admin.id == id {
        return Err(ApiError::conflict(
            "Change your own password on the Security page, with your current password.",
        ));
    }
    let user = state.accounts.service().user(&id);
    user.map_err(AccountError::from)?;
    state.accounts.ensure_password_here(&id)?;
    let hash = Accounts::hash_password(typed.password)
        .await
        .map_err(|why| ApiError::from(why).at("password"))?;
    let actor = access::actor();
    finish(async move {
        let user = state.accounts.reset_password(&id, hash, &actor).await?;
        state.two_factor.forget(&user.id);
        Ok(())
    })
    .await?;
    Ok(no_store_json(StatusCode::OK, json!({"changed": true})))
}
