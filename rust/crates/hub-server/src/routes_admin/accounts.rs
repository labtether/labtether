//! Routes for the caller's identity, accounts and API keys.

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use labtether_hub_core::auth::{self, HUB_KEY_OWNER_ID, Role};

use super::models::{
    ApiKeyRecord, ChangeRoleRequest, CreateApiKeyRequest, CreateUserRequest, CreatedApiKey,
    UserRecord, WhoamiResponse,
};
use super::{AdminApiState, err};
use crate::access;
use crate::accounts::{AccountError, Accounts, NewAccount, NewKey};
use crate::edits::finish;
use crate::http_util::ApiError;
use crate::routes_auth::AuthKind;

pub(super) async fn whoami(State(s): State<AdminApiState>, h: HeaderMap) -> Response {
    if !s.auth(&h) {
        return unauthorized();
    }
    let caller = access::current().filter(|caller| caller.kind != AuthKind::ApiToken);
    let who = match caller {
        None => WhoamiResponse {
            user_id: s.principal.to_string(),
            role: s.role.to_string(),
            auth_type: "bearer_token".into(),
            key_id: None,
            scopes: vec!["*".into()],
            allowed_assets: Vec::new(),
        },
        Some(caller) => WhoamiResponse {
            user_id: caller.id,
            role: caller.role.to_string(),
            auth_type: if caller.kind == AuthKind::ApiKey {
                "api_key"
            } else {
                "session"
            }
            .into(),
            key_id: caller.key_id,
            scopes: caller.scopes,
            allowed_assets: Vec::new(),
        },
    };
    Json(who).into_response()
}

pub(super) async fn list_users(State(s): State<AdminApiState>, h: HeaderMap) -> Response {
    if !s.auth(&h) {
        return unauthorized();
    }
    match s.accounts.service().list_users() {
        Ok(users) => {
            let users: Vec<UserRecord> = users
                .into_iter()
                .map(|user| user_record(&s.accounts, user))
                .collect();
            Json(users).into_response()
        }
        Err(failure) => refused(failure.into()),
    }
}

pub(super) async fn create_user(
    State(s): State<AdminApiState>,
    h: HeaderMap,
    Json(req): Json<CreateUserRequest>,
) -> Response {
    if !s.auth(&h) {
        return unauthorized();
    }
    let role = match parse_role(&req.role) {
        Ok(role) => role,
        Err(failure) => return refused(failure),
    };
    let new = NewAccount {
        username: req.username,
        display_name: req.display_name,
        password: req.password,
        role,
    };
    match s.accounts.create_user(new).await {
        Ok(user) => (StatusCode::CREATED, Json(user_record(&s.accounts, user))).into_response(),
        Err(failure) => refused(failure),
    }
}

pub(super) async fn disable_user(
    State(s): State<AdminApiState>,
    Path(id): Path<String>,
    h: HeaderMap,
) -> Response {
    set_disabled(&s, &id, &h, true).await
}

pub(super) async fn enable_user(
    State(s): State<AdminApiState>,
    Path(id): Path<String>,
    h: HeaderMap,
) -> Response {
    set_disabled(&s, &id, &h, false).await
}

async fn set_disabled(s: &AdminApiState, id: &str, h: &HeaderMap, disabled: bool) -> Response {
    if !s.auth(h) {
        return unauthorized();
    }
    match s.accounts.set_user_disabled(id, disabled).await {
        Ok(user) => {
            if disabled && let Some(fleet) = &s.fleet {
                fleet.disable_for_user(&user.id, &access::actor()).await;
            }
            Json(user_record(&s.accounts, user)).into_response()
        }
        Err(failure) => refused(failure),
    }
}

/// `PUT /api/v2/users/{id}/role`
pub(super) async fn change_role(
    State(s): State<AdminApiState>,
    Path(id): Path<String>,
    h: HeaderMap,
    Json(req): Json<ChangeRoleRequest>,
) -> Result<Json<UserRecord>, ApiError> {
    if !s.auth(&h) {
        return Err(ApiError::unauthorized());
    }
    // Not `parse_role`: a missing role must not turn somebody into a viewer.
    let role = Role::parse(&req.role).ok_or_else(unknown_role)?;
    let actor = access::actor();
    finish(async move {
        let user = s.accounts.change_role(&id, role, &actor).await?;
        if let Some(fleet) = &s.fleet {
            fleet.follow_role(&user, &actor).await;
        }
        Ok(Json(user_record(&s.accounts, user)))
    })
    .await
}

pub(super) async fn list_keys(State(s): State<AdminApiState>, h: HeaderMap) -> Response {
    if !s.auth(&h) {
        return unauthorized();
    }
    match s.accounts.service().list_api_keys(None) {
        Ok(mut keys) => {
            keys.sort_by(|a, b| (a.created_unix, &a.name).cmp(&(b.created_unix, &b.name)));
            let keys: Vec<ApiKeyRecord> = keys.into_iter().map(key_record).collect();
            Json(keys).into_response()
        }
        Err(failure) => refused(failure.into()),
    }
}

pub(super) async fn create_key(
    State(s): State<AdminApiState>,
    h: HeaderMap,
    Json(req): Json<CreateApiKeyRequest>,
) -> Response {
    if !s.auth(&h) {
        return unauthorized();
    }
    let role = match parse_role(&req.role) {
        Ok(role) => role,
        Err(failure) => return refused(failure),
    };
    if req.allowed_assets.iter().any(|id| !id.trim().is_empty()) {
        return refused(AccountError::bad_request(
            "A key cannot be limited to some devices yet. Leave allowed_assets empty.",
        ));
    }
    let new = NewKey {
        name: req.name,
        role,
        scopes: req.scopes,
        expires_unix: req.expires_unix,
    };
    match s.accounts.create_key(new).await {
        Ok((secret, key)) => {
            let created = CreatedApiKey {
                key: key_record(key),
                secret,
            };
            crate::http_util::no_store_json(StatusCode::CREATED, created)
        }
        Err(failure) => refused(failure),
    }
}

pub(super) async fn delete_key(
    State(s): State<AdminApiState>,
    Path(id): Path<String>,
    h: HeaderMap,
) -> Response {
    if !s.auth(&h) {
        return unauthorized();
    }
    match s.accounts.delete_key(&id).await {
        Ok(()) => {
            if let Some(fleet) = &s.fleet {
                fleet.disable_for_key(&id, &access::actor()).await;
            }
            StatusCode::NO_CONTENT.into_response()
        }
        Err(failure) => refused(failure),
    }
}

fn user_record(accounts: &Accounts, user: auth::UserRecord) -> UserRecord {
    let service = accounts.service();
    let provider = if service.uses_sso(&user.id) {
        "oidc"
    } else {
        "local"
    };
    UserRecord {
        can_sign_in: service.can_sign_in(&user.id),
        two_factor: service.uses_two_factor(&user.id),
        id: user.id,
        username: user.username,
        display_name: user.display_name,
        role: user.role.to_string(),
        auth_provider: provider.into(),
        disabled: user.disabled,
        created_unix: user.created_unix,
    }
}

fn key_record(key: auth::ApiKeyRecord) -> ApiKeyRecord {
    ApiKeyRecord {
        id: key.id,
        created_by: if key.user_id == HUB_KEY_OWNER_ID {
            access::HUB_TOKEN_NAME.to_owned()
        } else {
            key.user_id
        },
        name: key.name,
        role: key.role.to_string(),
        scopes: key.scopes,
        allowed_assets: Vec::new(),
        prefix: format!("{}{}", auth::API_KEY_PREFIX_TAG, key.key_prefix),
        created_unix: key.created_unix,
        last_used_unix: key.last_used_unix,
        expires_unix: key.expires_unix,
        revoked: key.revoked,
    }
}

fn parse_role(raw: &str) -> Result<Role, AccountError> {
    if raw.trim().is_empty() {
        return Ok(Role::Viewer);
    }
    Role::parse(raw).ok_or_else(unknown_role)
}

fn unknown_role() -> AccountError {
    AccountError::bad_request("The role is viewer, operator or admin.")
}

fn unauthorized() -> Response {
    err(StatusCode::UNAUTHORIZED, "unauthorized", "bad token")
}

fn refused(failure: AccountError) -> Response {
    err(failure.status, failure.code(), &failure.message)
}
