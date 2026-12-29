//! The first admin account. Only the Hub API token can create it, and only once.

use axum::body::Body;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use labtether_hub_core::auth::Role;

use super::models::{AuthKind, BeforeSignIn, OwnerCreated, OwnerSetupStatus, SetupRequest};
use super::{AuthApiState, MAX_REQUEST_BYTES, auth_err, require_caller};
use crate::accounts::{AccountError, NewAccount};
use crate::browser::{FROM_BROWSER, set_session_cookie_value, with_cookie};
use crate::demo::{DEMO_USERNAME, issue_demo_session};
use crate::http_util::{ApiError, extract_bearer, no_store_json, read_json_body};
use crate::sign_in_limit::Client;

pub(super) async fn setup_status(
    State(state): State<AuthApiState>,
    client: Client,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    require_hub_token(&state, client, &headers).await?;
    let account_exists = state
        .accounts
        .service()
        .has_accounts()
        .map_err(|err| refused(err.into()))?;
    Ok(no_store_json(
        StatusCode::OK,
        OwnerSetupStatus { account_exists },
    ))
}

/// Tells the page in a browser whether to show the sign-in, the first setup, or neither because
/// its session goes on. Anybody may ask, because nobody is signed in yet. Creating the account
/// still takes the Hub API token.
pub(super) async fn before_sign_in(
    State(state): State<AuthApiState>,
    client: Client,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let caller = require_caller(&state, &headers).ok();
    let person = caller.filter(|caller| caller.kind == AuthKind::Session);
    let demo_mode = state.demo().is_enabled();
    if demo_mode && person.is_none() && headers.contains_key(&FROM_BROWSER) {
        let (token, ttl) = issue_demo_session(&state, client)?;
        let resp = no_store_json(
            StatusCode::OK,
            BeforeSignIn {
                account_exists: true,
                username: Some(DEMO_USERNAME.to_owned()),
                demo_mode: true,
            },
        );
        return Ok(with_cookie(resp, &set_session_cookie_value(&token, ttl)));
    }
    let account_exists = state
        .accounts
        .service()
        .has_accounts()
        .map_err(|err| refused(err.into()))?;
    Ok(no_store_json(
        StatusCode::OK,
        BeforeSignIn {
            account_exists,
            username: person.map(|person| person.name),
            demo_mode,
        },
    ))
}

pub(super) async fn create_owner(
    State(state): State<AuthApiState>,
    client: Client,
    headers: HeaderMap,
    body: Body,
) -> Result<Response, ApiError> {
    require_hub_token(&state, client, &headers).await?;
    let req: SetupRequest = read_json_body(body, MAX_REQUEST_BYTES)
        .await
        .map_err(ApiError::with_no_store)?;
    let owner = state
        .accounts
        .create_first_admin(NewAccount {
            username: req.username,
            display_name: req.display_name,
            password: req.password,
            role: Role::Admin,
        })
        .await
        .map_err(refused)?;
    Ok(no_store_json(
        StatusCode::CREATED,
        OwnerCreated {
            user_id: owner.id,
            username: owner.username,
            role: owner.role,
        },
    ))
}

async fn require_hub_token(
    state: &AuthApiState,
    client: Client,
    headers: &HeaderMap,
) -> Result<(), ApiError> {
    state.limit.token(client)?;
    let caller = match require_caller(state, headers) {
        Ok(caller) => caller,
        Err(refused) => {
            if let Some(token) = extract_bearer(headers) {
                state.limit.wrong_token(client, token).await;
            }
            return Err(refused);
        }
    };
    if caller.kind != AuthKind::ApiToken {
        return Err(auth_err(ApiError::forbidden(
            "Use the Hub API token to create the first account.",
        )));
    }
    Ok(())
}

fn refused(err: AccountError) -> ApiError {
    auth_err(ApiError::new(err.status, err.message))
}
