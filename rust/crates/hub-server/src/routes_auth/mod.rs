//! Authenticated identity, session, enrollment token, and agent certificate
//! API sub-router for the LabTether Rust Hub.

mod account;
mod enrollment;
mod models;
mod passwords;
mod pg_sync;
mod sessions;
mod setup;
mod sso;
#[cfg(test)]
mod tests;
mod two_factor;

use std::sync::{Arc, RwLock};

use aws_lc_rs::digest::{SHA256, digest};
use axum::Router;
use axum::body::Body;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::{delete, get, post, put};
use data_encoding::HEXLOWER;
use labtether_client_core::two_factor::CodeNeeded;
use labtether_hub_core::TokenRegistry;
use labtether_hub_core::auth::{
    AuthError, AuthService, DEFAULT_SESSION_TTL_SECS, Principal, Role, UserRecord,
};
use labtether_hub_core::secrets::EnrollmentManager;
use labtether_hub_db::unix_now;

use crate::access::{self, Caller};
use crate::accounts::Accounts;
use crate::audit_log::AuditLog;
use crate::data_key::KeySlot;
use crate::demo::DemoControl;
use crate::http_util::{ApiError, no_store_json, read_json_body};
use crate::notifications::Notifications;
use crate::pg_backing::PgHubRepos;
use crate::routes_fleet::FleetApiState;
use crate::routes_parity::ParityApiState;
use crate::sign_in_limit::{Client, SignInLimit};
use crate::ws_broker::AgentBroker;
use enrollment::{
    create_enrollment_token, enroll_agent, list_certs, list_enrollment_tokens, revoke_cert,
    revoke_enrollment_token,
};
use sso::SingleSignOn;
use two_factor::TwoFactor;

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

/// Shared handles cleaned up when a user deletes their own account.
#[derive(Clone)]
pub(crate) struct AccountCleanup {
    pub(crate) fleet: FleetApiState,
    pub(crate) notifications: Notifications,
    pub(crate) parity: ParityApiState,
}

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
    two_factor: TwoFactor,
    sso: SingleSignOn,
    account_cleanup: Option<AccountCleanup>,
    demo: DemoControl,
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
            two_factor: TwoFactor::default(),
            sso: SingleSignOn::default(),
            account_cleanup: None,
            demo: DemoControl::default(),
        }
    }

    pub(crate) fn with_account_cleanup(
        mut self,
        fleet: FleetApiState,
        notifications: Notifications,
        parity: ParityApiState,
    ) -> Self {
        self.account_cleanup = Some(AccountCleanup {
            fleet,
            notifications,
            parity,
        });
        self
    }

    pub(crate) fn with_demo(mut self, demo: DemoControl) -> Self {
        self.demo = demo;
        self
    }

    pub(crate) fn demo(&self) -> &DemoControl {
        &self.demo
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

    /// Encrypts the keys of authenticator apps and the client secret of a provider.
    pub fn with_key(mut self, key: KeySlot) -> Self {
        self.two_factor.key = key.clone();
        self.sso.key = key;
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

    /// Hydrates accounts, sessions, API keys, sign-in settings, enrollment tokens and agent
    /// certificates.
    pub async fn hydrate_from_pg(&self) -> Result<(), String> {
        let Some(pg) = &self.pg else {
            return Ok(());
        };
        self.accounts.hydrate_from_pg().await?;
        self.sso.hydrate_from_pg(pg).await?;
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
        .route("/api/v2/auth/login/2fa", post(two_factor::end_sign_in))
        .route("/api/v2/auth/logout", post(logout))
        .route("/api/v2/auth/account", delete(account::delete_own))
        .route("/api/v2/auth/password", post(passwords::change_mine))
        .route(
            "/api/v2/auth/2fa",
            get(two_factor::state_of_mine).delete(two_factor::turn_off),
        )
        .route("/api/v2/auth/2fa/setup", post(two_factor::set_up))
        .route("/api/v2/auth/2fa/verify", post(two_factor::turn_on))
        .route(
            "/api/v2/auth/2fa/recovery-codes",
            post(two_factor::new_recovery_codes),
        )
        .route(
            "/api/v2/auth/sessions",
            get(sessions::list_mine).delete(sessions::end_my_others),
        )
        .route("/api/v2/auth/sessions/{id}", delete(sessions::end_mine))
        .route("/api/v2/users/{id}/2fa", delete(two_factor::reset_for_user))
        .route("/api/v2/users/{id}/password", put(passwords::set_for_user))
        .route(
            "/api/v2/users/{id}/sessions",
            delete(sessions::end_for_user),
        )
        .merge(sso::routes())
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
    let result = tokio::task::spawn_blocking(move || {
        let guard = auth
            .read()
            .map_err(|_| auth_err(ApiError::internal("authentication state unavailable")))?;
        guard
            .verify_password(&req.username, &req.password)
            .map_err(map_login_error)
    })
    .await
    .map_err(|_| auth_err(ApiError::internal("authentication worker failed")))?;
    let known = match result {
        Ok(known) => known,
        Err(refused) => {
            state.limit.wrong_password(tried, &username).await;
            return Err(refused);
        }
    };
    tried.right();
    let _changes = state.accounts.hold_changes().await;
    if !state.accounts.service().is_still_password(&known) {
        return Err(map_login_error(AuthError::InvalidCredentials));
    }
    let user = known.user;
    // Only now, so nobody learns from the first step whether an account has a second one.
    if state.accounts.service().uses_two_factor(&user.id) {
        let needed: CodeNeeded = state.two_factor.challenge(&user.id)?;
        return Ok(no_store_json(StatusCode::OK, needed));
    }
    start_session(&state, &user.id, "").await
}

/// Signs a person in who passed every step, and answers with their token. `detail` says in
/// the audit log how they signed in. Callers hold [`Accounts::hold_changes`].
async fn start_session(
    state: &AuthApiState,
    user_id: &str,
    detail: &str,
) -> Result<Response, ApiError> {
    let (outcome, session) = {
        let auth = state.accounts.service();
        let user = auth.user(user_id).map_err(map_login_error)?;
        let issued = auth.issue_session(user_id, DEFAULT_SESSION_TTL_SECS);
        let (token, session) = issued.map_err(map_login_error)?;
        let outcome = LoginResponse {
            token,
            user_id: user.id,
            username: user.username,
            role: user.role,
            expires_unix: session.expires_unix,
        };
        (outcome, session)
    };
    let audit = state.accounts.audit();
    audit
        .record_for(&outcome.username, "auth.login", "", "allowed", detail)
        .await;
    if let Some(pg) = &state.pg {
        pg_sync::persist_session(
            pg,
            &session.token_hash,
            &session.user_id,
            session.created_unix,
            session.expires_unix,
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
