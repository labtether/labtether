//! Authenticated identity, session, enrollment token, and agent certificate
//! API sub-router for the LabTether Rust Hub.

mod models;
mod pg_sync;
#[cfg(test)]
mod tests;

use std::sync::{Arc, RwLock};

use aws_lc_rs::digest::{SHA256, digest};
use axum::Router;
use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::{delete, get, post};
use data_encoding::HEXLOWER;
use labtether_hub_core::TokenRegistry;
use labtether_hub_core::auth::{
    AuthError, AuthService, DEFAULT_SESSION_TTL_SECS, Principal, Role, UserRecord,
};
use labtether_hub_core::secrets::{EnrollmentManager, SecretsError};
use labtether_hub_db::unix_now;

use crate::http_util::{ApiError, no_store_json, read_json_body};
use crate::pg_backing::PgHubRepos;

pub use models::{
    AuthKind, CreateEnrollmentTokenRequest, CreateEnrollmentTokenResponse, EnrollAgentRequest,
    EnrollmentTokenSummary, ErrorBody, LoginRequest, LoginResponse, LogoutResponse, MeResponse,
};

/// Default lifetime applied to issued enrollment tokens when `ttl_seconds` is omitted.
pub const DEFAULT_ENROLLMENT_TTL_SECS: i64 = 15 * 60;
/// Maximum allowed lifetime for issued enrollment tokens (24 hours).
pub const MAX_ENROLLMENT_TTL_SECS: i64 = 24 * 60 * 60;
/// Default certificate validity window when omitted during enrollment (365 days).
pub const DEFAULT_CERT_TTL_SECS: i64 = 365 * 24 * 60 * 60;

const MAX_REQUEST_BYTES: usize = 64 * 1024;
const API_TOKEN_PRINCIPAL: &str = "api-token";

/// Shared state backing [`auth_router`].
#[derive(Clone)]
pub struct AuthApiState {
    api_tokens: Arc<TokenRegistry>,
    auth: Arc<RwLock<AuthService>>,
    enrollment: Arc<RwLock<EnrollmentManager>>,
    pg: Option<Arc<PgHubRepos>>,
}

impl Default for AuthApiState {
    fn default() -> Self {
        Self {
            api_tokens: Arc::new(TokenRegistry::default()),
            auth: Arc::new(RwLock::new(AuthService::new())),
            enrollment: Arc::new(RwLock::new(EnrollmentManager::new())),
            pg: None,
        }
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
            auth,
            enrollment,
            pg: None,
        }
    }

    pub fn with_pg(mut self, pg: Option<Arc<PgHubRepos>>) -> Self {
        self.pg = pg;
        self
    }

    pub fn pg_repos(&self) -> Option<&Arc<PgHubRepos>> {
        self.pg.as_ref()
    }

    /// Hydrates users, enrollment tokens, and agent certificates from PostgreSQL.
    pub async fn hydrate_from_pg(&self) -> Result<(), String> {
        let Some(pg) = &self.pg else {
            return Ok(());
        };
        pg_sync::hydrate_auth(pg, &self.auth, &self.enrollment).await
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
        .route(
            "/api/v2/enrollment/tokens",
            post(create_enrollment_token).get(list_enrollment_tokens),
        )
        .route(
            "/api/v2/enrollment/tokens/{id}",
            delete(revoke_enrollment_token),
        )
        .route("/api/v2/enrollment/enroll", post(enroll_agent))
        .route("/api/v2/certs", get(list_certs))
        .route("/api/v2/certs/{asset_id}/revoke", post(revoke_cert))
        .with_state(state)
}

async fn login(State(state): State<AuthApiState>, body: Body) -> Result<Response, ApiError> {
    let req: LoginRequest = read_json_body(body, MAX_REQUEST_BYTES)
        .await
        .map_err(ApiError::with_no_store)?;
    let auth = Arc::clone(&state.auth);
    let (outcome, token_hash, created_unix) =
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
        .map_err(|_| auth_err(ApiError::internal("authentication worker failed")))??;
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
            .write()
            .map_err(|_| auth_err(ApiError::internal("authentication state unavailable")))?;
        let _principal = verify_session_token(&guard, token)?;
        guard.revoke_session(token).map_err(|err| match err {
            AuthError::LockPoisoned => {
                auth_err(ApiError::internal("authentication state unavailable"))
            }
            _ => auth_err(ApiError::unauthorized_msg(
                "valid session bearer token required",
            )),
        })?;
    }
    if let Some(pg) = &state.pg {
        let _ = pg.auth.revoke_session(&sha256_hex(token)).await;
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
            principal_id: caller.principal_id,
            username: caller.username,
            role: caller.role,
            auth_kind: caller.auth_kind,
        },
    ))
}

async fn create_enrollment_token(
    State(state): State<AuthApiState>,
    headers: HeaderMap,
    body: Body,
) -> Result<Response, ApiError> {
    let caller = require_admin(&state, &headers)?;
    let req: CreateEnrollmentTokenRequest = read_json_body(body, MAX_REQUEST_BYTES)
        .await
        .map_err(ApiError::with_no_store)?;
    let ttl_secs = match req.ttl_seconds {
        None => DEFAULT_ENROLLMENT_TTL_SECS,
        Some(secs) if secs <= 0 => {
            return Err(auth_err(ApiError::bad_request(
                "ttl_seconds must be greater than zero",
            )));
        }
        Some(secs) if secs > MAX_ENROLLMENT_TTL_SECS => {
            return Err(auth_err(ApiError::bad_request(format!(
                "ttl_seconds must not exceed {MAX_ENROLLMENT_TTL_SECS}"
            ))));
        }
        Some(secs) => secs,
    };
    let (token, record) = {
        let guard = state
            .enrollment
            .write()
            .map_err(|_| auth_err(ApiError::internal("enrollment state unavailable")))?;
        guard
            .issue_token(&req.label, &caller.principal_id, ttl_secs, unix_now())
            .map_err(map_secrets_error)?
    };
    if let Some(pg) = &state.pg {
        pg_sync::persist_enrollment_token(pg, &record).await;
    }
    Ok(no_store_json(
        StatusCode::CREATED,
        CreateEnrollmentTokenResponse {
            id: record.id,
            token,
            label: record.label,
            expires_unix: record.expires_unix,
        },
    ))
}

async fn list_enrollment_tokens(
    State(state): State<AuthApiState>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    require_caller(&state, &headers)?;
    let tokens: Vec<EnrollmentTokenSummary> = {
        let guard = state
            .enrollment
            .read()
            .map_err(|_| auth_err(ApiError::internal("enrollment state unavailable")))?;
        guard
            .list_tokens()
            .into_iter()
            .map(EnrollmentTokenSummary::from)
            .collect()
    };
    Ok(no_store_json(StatusCode::OK, tokens))
}

async fn revoke_enrollment_token(
    State(state): State<AuthApiState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    require_caller(&state, &headers)?;
    let record = {
        let guard = state
            .enrollment
            .write()
            .map_err(|_| auth_err(ApiError::internal("enrollment state unavailable")))?;
        guard.revoke_token(&id).map_err(map_secrets_error)?
    };
    if let Some(pg) = &state.pg {
        let _ = pg.secrets.revoke_enrollment_token(&record.id).await;
    }
    Ok(no_store_json(
        StatusCode::OK,
        EnrollmentTokenSummary::from(record),
    ))
}

async fn enroll_agent(State(state): State<AuthApiState>, body: Body) -> Result<Response, ApiError> {
    let req: EnrollAgentRequest = read_json_body(body, MAX_REQUEST_BYTES)
        .await
        .map_err(ApiError::with_no_store)?;
    let now = unix_now();
    let not_before = req.not_before_unix.unwrap_or(now);
    let not_after = req
        .not_after_unix
        .unwrap_or_else(|| now.saturating_add(DEFAULT_CERT_TTL_SECS));
    let cert = {
        let guard = state
            .enrollment
            .write()
            .map_err(|_| auth_err(ApiError::internal("enrollment state unavailable")))?;
        guard
            .redeem_token(
                &req.enrollment_token,
                &req.asset_id,
                &req.fingerprint_sha256,
                &req.subject,
                not_before,
                not_after,
                now,
            )
            .map_err(map_secrets_error)?
    };
    if let Some(pg) = &state.pg {
        let token_hash = sha256_hex(&req.enrollment_token);
        let _ = pg
            .secrets
            .redeem_enrollment_token_and_upsert_cert(
                &token_hash,
                &cert.asset_id,
                &cert.fingerprint_sha256,
                &cert.subject,
                cert.not_before_unix,
                cert.not_after_unix,
                now,
            )
            .await;
    }
    Ok(no_store_json(StatusCode::CREATED, cert))
}

async fn list_certs(
    State(state): State<AuthApiState>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    require_caller(&state, &headers)?;
    let certs = {
        let guard = state
            .enrollment
            .read()
            .map_err(|_| auth_err(ApiError::internal("enrollment state unavailable")))?;
        guard.list_certificates()
    };
    Ok(no_store_json(StatusCode::OK, certs))
}

async fn revoke_cert(
    State(state): State<AuthApiState>,
    Path(asset_id): Path<String>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    require_caller(&state, &headers)?;
    let now = unix_now();
    let cert = {
        let guard = state
            .enrollment
            .write()
            .map_err(|_| auth_err(ApiError::internal("enrollment state unavailable")))?;
        guard
            .revoke_agent_cert(&asset_id, now)
            .map_err(map_secrets_error)?
    };
    if let Some(pg) = &state.pg {
        let _ = pg.secrets.revoke_agent_cert(&cert.asset_id, now).await;
    }
    Ok(no_store_json(StatusCode::OK, cert))
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct AuthenticatedCaller {
    principal_id: String,
    username: String,
    role: Role,
    auth_kind: AuthKind,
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

fn require_caller(
    state: &AuthApiState,
    headers: &HeaderMap,
) -> Result<AuthenticatedCaller, ApiError> {
    let token = extract_bearer_strict(headers)
        .ok_or_else(|| auth_err(ApiError::unauthorized_msg("valid bearer token required")))?;
    if state.api_tokens.verify(token).is_ok() {
        return Ok(AuthenticatedCaller {
            principal_id: API_TOKEN_PRINCIPAL.to_owned(),
            username: API_TOKEN_PRINCIPAL.to_owned(),
            role: Role::Admin,
            auth_kind: AuthKind::ApiToken,
        });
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
            _ => auth_err(ApiError::unauthorized_msg("valid bearer token required")),
        })?;
    Ok(AuthenticatedCaller {
        principal_id: principal.user_id,
        username: principal.username,
        role: principal.role,
        auth_kind: AuthKind::Session,
    })
}

fn require_admin(
    state: &AuthApiState,
    headers: &HeaderMap,
) -> Result<AuthenticatedCaller, ApiError> {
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

fn map_secrets_error(err: SecretsError) -> ApiError {
    let status = match err {
        SecretsError::InvalidInput(_)
        | SecretsError::InvalidFingerprint
        | SecretsError::InvalidCertificateWindow => StatusCode::BAD_REQUEST,
        SecretsError::NotFound(_) => StatusCode::NOT_FOUND,
        SecretsError::InvalidToken
        | SecretsError::TokenExpired
        | SecretsError::TokenRevoked
        | SecretsError::FingerprintMismatch
        | SecretsError::CertificateRevoked
        | SecretsError::CertificateNotYetValid
        | SecretsError::CertificateExpired => StatusCode::UNAUTHORIZED,
        SecretsError::TokenAlreadyUsed | SecretsError::DuplicateFingerprint => StatusCode::CONFLICT,
        SecretsError::Crypto(_)
        | SecretsError::RandomGenerationFailed
        | SecretsError::VersionOverflow
        | SecretsError::TimestampOverflow
        | SecretsError::LockPoisoned => StatusCode::INTERNAL_SERVER_ERROR,
    };
    auth_err(ApiError::new(status, err.to_string()))
}
