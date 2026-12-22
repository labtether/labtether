//! Authenticated identity, session, enrollment token, and agent certificate
//! API sub-router for the LabTether Rust Hub.

mod enrollment;
mod models;
mod pg_sync;
mod setup;
#[cfg(test)]
mod tests;

use std::sync::{Arc, RwLock};

use aws_lc_rs::digest::{SHA256, digest};
use axum::Router;
use axum::body::Body;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::{delete, get, post};
use data_encoding::HEXLOWER;
use labtether_hub_core::TokenRegistry;
use labtether_hub_core::auth::{
    AuthError, AuthService, DEFAULT_SESSION_TTL_SECS, Principal, Role, UserRecord,
};
use labtether_hub_core::secrets::EnrollmentManager;
use labtether_hub_db::unix_now;

use crate::access::{self, Caller};
use crate::accounts::Accounts;
use crate::audit_log::AuditLog;
use crate::http_util::{ApiError, no_store_json, read_json_body};
use crate::pg_backing::PgHubRepos;
use crate::sign_in_limit::{Client, SignInLimit};
use crate::ws_broker::AgentBroker;
use enrollment::{
    create_enrollment_token, enroll_agent, list_certs, list_enrollment_tokens, revoke_cert,
    revoke_enrollment_token,
};

pub use models::{
    AuthKind, CreateEnrollmentTokenRequest, CreateEnrollmentTokenResponse, EnrollAgentRequest,
    EnrollmentTokenSummary, ErrorBody, LoginRequest, LoginResponse, LogoutResponse, MeResponse,
    OwnerCreated, OwnerSetupStatus, SetupRequest,
};

/// Default lifetime applied to issued enrollment tokens when `ttl_seconds` is omitted.
pub const DEFAULT_ENROLLMENT_TTL_SECS: i64 = 15 * 60;
/// Maximum allowed lifetime for issued enrollment tokens (24 hours).
pub const MAX_ENROLLMENT_TTL_SECS: i64 = 24 * 60 * 60;
/// Default certificate validity window when omitted during enrollment (365 days).
pub const DEFAULT_CERT_TTL_SECS: i64 = 365 * 24 * 60 * 60;

const MAX_REQUEST_BYTES: usize = 64 * 1024;

/// Shared state backing [`auth_router`].
#[derive(Clone)]
pub struct AuthApiState {
    api_tokens: Arc<TokenRegistry>,
    auth: Arc<RwLock<AuthService>>,
    enrollment: Arc<RwLock<EnrollmentManager>>,
    pg: Option<Arc<PgHubRepos>>,
    accounts: Accounts,
    agents: Option<Arc<AgentBroker>>,
    limit: SignInLimit,
}

impl Default for AuthApiState {
    fn default() -> Self {
        Self::with_components(
            Arc::new(TokenRegistry::default()),
            Arc::new(RwLock::new(AuthService::new())),
            Arc::new(RwLock::new(EnrollmentManager::new())),
        )
    }
}

impl AuthApiState {
    /// Creates fresh in-memory state, allowing `api_token` when non-empty.
    pub fn new(api_token: &str) -> Self {
        let state = Self::default();
        if !api_token.is_empty() {
            state.allow_token(api_token);
        }
        state
    }

    /// Creates state from explicit shared registries and domain services.
    pub fn with_components(
        api_tokens: Arc<TokenRegistry>,
        auth: Arc<RwLock<AuthService>>,
        enrollment: Arc<RwLock<EnrollmentManager>>,
    ) -> Self {
        Self {
            api_tokens,
            accounts: Accounts::new(Arc::clone(&auth), None, AuditLog::default()),
            auth,
            enrollment,
            pg: None,
            agents: None,
            limit: SignInLimit::default(),
        }
    }

    /// Shares the accounts and audit log of the whole Hub, and lets a revoked device be
    /// disconnected at once.
    pub fn with_accounts_and_agents(
        mut self,
        accounts: Accounts,
        agents: Arc<AgentBroker>,
    ) -> Self {
        self.accounts = accounts;
        self.agents = Some(agents);
        self
    }

    /// Shares the limit on wrong passwords and tokens with the agent routes.
    pub fn with_limit(mut self, limit: SignInLimit) -> Self {
        self.limit = limit;
        self
    }

    pub fn accounts(&self) -> &Accounts {
        &self.accounts
    }

    pub fn with_pg(mut self, pg: Option<Arc<PgHubRepos>>) -> Self {
        self.pg = pg;
        self
    }

    pub fn pg_repos(&self) -> Option<&Arc<PgHubRepos>> {
        self.pg.as_ref()
    }

    /// Hydrates accounts, sessions, API keys, enrollment tokens and agent certificates.
    pub async fn hydrate_from_pg(&self) -> Result<(), String> {
        let Some(pg) = &self.pg else {
            return Ok(());
        };
        self.accounts.hydrate_from_pg().await?;
        pg_sync::hydrate_enrollment(pg, &self.enrollment).await
    }

    /// Allows a static bootstrap/admin bearer token.
    pub fn allow_token(&self, token: &str) {
        self.api_tokens.allow(token);
    }

    /// Revokes a static bootstrap/admin bearer token immediately.
    pub fn revoke_token(&self, token: &str) {
        self.api_tokens.revoke(token);
    }

    /// Creates a local administrator account in the backing [`AuthService`].
    pub fn seed_admin_user(&self, username: &str, password: &str) -> Result<UserRecord, AuthError> {
        let guard = self.auth.write().map_err(|_| AuthError::LockPoisoned)?;
        guard.create_user(username, username, Role::Admin, password)
    }

    pub fn api_tokens(&self) -> &Arc<TokenRegistry> {
        &self.api_tokens
    }

    pub fn auth(&self) -> &Arc<RwLock<AuthService>> {
        &self.auth
    }

    pub fn enrollment(&self) -> &Arc<RwLock<EnrollmentManager>> {
        &self.enrollment
    }
}

/// Mounts `/api/v2` identity, session, enrollment token, and agent certificate routes.
pub fn auth_router(state: AuthApiState) -> Router {
    Router::new()
        .route("/api/v2/auth/login", post(login))
        .route("/api/v2/auth/logout", post(logout))
        .route("/api/v2/auth/me", get(me))
        .route("/api/v2/auth/start", get(setup::before_sign_in))
        .route(
            "/api/v2/auth/setup",
            get(setup::setup_status).post(setup::create_owner),
        )
        .route(
            "/api/v2/enrollment/tokens",
            post(create_enrollment_token).get(list_enrollment_tokens),
        )
        .route(
            "/api/v2/enrollment/tokens/{id}",
            delete(revoke_enrollment_token),
        )
        .route("/api/v2/enrollment/enroll", post(enroll_agent))
        .route("/api/v2/enrollment/devices", get(enrollment::list_devices))
        .route(
            "/api/v2/enrollment/devices/{asset_id}",
            delete(enrollment::revoke_device),
        )
        .route("/api/v2/certs", get(list_certs))
        .route("/api/v2/certs/{asset_id}/revoke", post(revoke_cert))
        .with_state(state)
}

async fn login(
    State(state): State<AuthApiState>,
    client: Client,
    body: Body,
) -> Result<Response, ApiError> {
    let req: LoginRequest = read_json_body(body, MAX_REQUEST_BYTES)
        .await
        .map_err(ApiError::with_no_store)?;
    let auth = Arc::clone(&state.auth);
    let username = req.username.trim().to_ascii_lowercase();
    let tried = state.limit.password(client, &username)?;
    let result =
        tokio::task::spawn_blocking(move || -> Result<(LoginResponse, String, i64), ApiError> {
            let guard = auth
                .read()
                .map_err(|_| auth_err(ApiError::internal("authentication state unavailable")))?;
            let (token, session) = guard
                .authenticate_password(&req.username, &req.password, DEFAULT_SESSION_TTL_SECS)
                .map_err(map_login_error)?;
            let principal = match guard.validate_session_at(&token, session.created_unix) {
                Ok(principal) => principal,
                Err(err) => {
                    let _ = guard.revoke_session(&token);
                    return Err(map_login_error(err));
                }
            };
            let hash = sha256_hex(&token);
            Ok((
                LoginResponse {
                    token,
                    user_id: principal.user_id,
                    username: principal.username,
                    role: principal.role,
                    expires_unix: session.expires_unix,
                },
                hash,
                session.created_unix,
            ))
        })
        .await
        .map_err(|_| auth_err(ApiError::internal("authentication worker failed")))?;
    let (outcome, token_hash, created_unix) = match result {
        Ok(done) => done,
        Err(refused) => {
            state.limit.wrong_password(tried, &username).await;
            return Err(refused);
        }
    };
    tried.right();
    let audit = state.accounts.audit();
    audit
        .record_for(&outcome.username, "auth.login", "", "allowed", "")
        .await;
    if let Some(pg) = &state.pg {
        pg_sync::persist_session(
            pg,
            &token_hash,
            &outcome.user_id,
            created_unix,
            outcome.expires_unix,
        )
        .await;
    }
    Ok(no_store_json(StatusCode::OK, outcome))
}

async fn logout(
    State(state): State<AuthApiState>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let token = extract_bearer_strict(&headers).ok_or_else(|| {
        auth_err(ApiError::unauthorized_msg(
            "valid session bearer token required",
        ))
    })?;
    {
        let guard = state
            .auth
            .read()
            .map_err(|_| auth_err(ApiError::internal("authentication state unavailable")))?;
        verify_session_token(&guard, token)?;
    }
    // The database first: a session that is only gone from memory works again after a restart.
    if let Some(pg) = &state.pg {
        let revoked = pg.auth.revoke_session(&sha256_hex(token)).await;
        revoked.map_err(|_| {
            auth_err(ApiError::unavailable(
                "The Hub could not sign you out. Try again.",
            ))
        })?;
    }
    {
        let guard = state
            .auth
            .write()
            .map_err(|_| auth_err(ApiError::internal("authentication state unavailable")))?;
        guard.revoke_session(token).map_err(|err| match err {
            AuthError::LockPoisoned => {
                auth_err(ApiError::internal("authentication state unavailable"))
            }
            _ => auth_err(ApiError::unauthorized_msg(
                "valid session bearer token required",
            )),
        })?;
    }
    Ok(no_store_json(
        StatusCode::OK,
        LogoutResponse { revoked: true },
    ))
}

async fn me(State(state): State<AuthApiState>, headers: HeaderMap) -> Result<Response, ApiError> {
    let caller = require_caller(&state, &headers)?;
    Ok(no_store_json(
        StatusCode::OK,
        MeResponse {
            principal_id: caller.id,
            username: caller.name,
            role: caller.role,
            auth_kind: caller.kind,
        },
    ))
}

fn sha256_hex(raw: &str) -> String {
    HEXLOWER.encode(digest(&SHA256, raw.as_bytes()).as_ref())
}

fn auth_err(err: ApiError) -> ApiError {
    err.with_no_store()
}

fn extract_bearer_strict(headers: &HeaderMap) -> Option<&str> {
    crate::http_util::extract_bearer(headers).filter(|s| !s.chars().any(char::is_whitespace))
}

fn verify_session_token(auth: &AuthService, token: &str) -> Result<Principal, ApiError> {
    auth.validate_session_at(token, unix_now())
        .map_err(|err| match err {
            AuthError::LockPoisoned => {
                auth_err(ApiError::internal("authentication state unavailable"))
            }
            _ => auth_err(ApiError::unauthorized_msg(
                "valid session bearer token required",
            )),
        })
}

/// Returns who is calling. Behind the Hub's own check that is already known; a router
/// mounted on its own checks the token here.
fn require_caller(state: &AuthApiState, headers: &HeaderMap) -> Result<Caller, ApiError> {
    if let Some(caller) = access::current() {
        return Ok(caller);
    }
    let token = extract_bearer_strict(headers).ok_or_else(|| {
        auth_err(ApiError::unauthorized_msg(
            "This sign-in or key is not valid. Sign in again.",
        ))
    })?;
    if state.api_tokens.verify(token).is_ok() {
        return Ok(Caller::hub_token());
    }
    let guard = state
        .auth
        .read()
        .map_err(|_| auth_err(ApiError::internal("authentication state unavailable")))?;
    let principal = guard
        .validate_session_at(token, unix_now())
        .map_err(|err| match err {
            AuthError::LockPoisoned => {
                auth_err(ApiError::internal("authentication state unavailable"))
            }
            _ => auth_err(ApiError::unauthorized_msg(
                "This sign-in or key is not valid. Sign in again.",
            )),
        })?;
    Ok(Caller::from_principal(principal))
}

fn require_admin(state: &AuthApiState, headers: &HeaderMap) -> Result<Caller, ApiError> {
    let caller = require_caller(state, headers)?;
    if !caller.role.can_admin() {
        return Err(auth_err(ApiError::forbidden("admin role required")));
    }
    Ok(caller)
}

fn map_login_error(err: AuthError) -> ApiError {
    match err {
        AuthError::InvalidCredentials | AuthError::UserDisabled | AuthError::UserNotFound(_) => {
            auth_err(ApiError::unauthorized_msg("invalid credentials"))
        }
        AuthError::LockPoisoned | AuthError::CryptoFailed | AuthError::InvalidDuration => {
            auth_err(ApiError::internal("authentication service error"))
        }
        other => auth_err(ApiError::unauthorized_msg(other.to_string())),
    }
}
