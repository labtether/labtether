//! Authenticated identity, session, enrollment token, and agent certificate
//! API sub-router for the LabTether Rust Hub.

mod models;
#[cfg(test)]
mod tests;

use std::sync::{Arc, RwLock};

use axum::body::{Body, to_bytes};
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use labtether_hub_core::TokenRegistry;
use labtether_hub_core::auth::{
    AuthError, AuthService, DEFAULT_SESSION_TTL_SECS, Principal, Role, UserRecord,
};
use labtether_hub_core::secrets::{EnrollmentManager, SecretsError};
use labtether_hub_db::unix_now;
use serde::Serialize;
use serde::de::DeserializeOwned;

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
}

impl Default for AuthApiState {
    fn default() -> Self {
        Self {
            api_tokens: Arc::new(TokenRegistry::default()),
            auth: Arc::new(RwLock::new(AuthService::new())),
            enrollment: Arc::new(RwLock::new(EnrollmentManager::new())),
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
        }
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
    let req: LoginRequest = read_json_body(body, MAX_REQUEST_BYTES).await?;
    let auth = Arc::clone(&state.auth);
    let outcome = tokio::task::spawn_blocking(move || -> Result<LoginResponse, ApiError> {
        let guard = auth
            .read()
            .map_err(|_| ApiError::internal("authentication state unavailable"))?;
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
        Ok(LoginResponse {
            token,
            user_id: principal.user_id,
            username: principal.username,
            role: principal.role,
            expires_unix: session.expires_unix,
        })
    })
    .await
    .map_err(|_| ApiError::internal("authentication worker failed"))??;
    Ok(no_store_json(StatusCode::OK, outcome))
}

async fn logout(
    State(state): State<AuthApiState>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let token = extract_bearer(&headers)
        .ok_or_else(|| ApiError::unauthorized("valid session bearer token required"))?;
    let guard = state
        .auth
        .write()
        .map_err(|_| ApiError::internal("authentication state unavailable"))?;
    let _principal = verify_session_token(&guard, token)?;
    guard.revoke_session(token).map_err(|err| match err {
        AuthError::LockPoisoned => ApiError::internal("authentication state unavailable"),
        _ => ApiError::unauthorized("valid session bearer token required"),
    })?;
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
    let req: CreateEnrollmentTokenRequest = read_json_body(body, MAX_REQUEST_BYTES).await?;
    let ttl_secs = match req.ttl_seconds {
        None => DEFAULT_ENROLLMENT_TTL_SECS,
        Some(secs) if secs <= 0 => {
            return Err(ApiError::bad_request(
                "ttl_seconds must be greater than zero",
            ));
        }
        Some(secs) if secs > MAX_ENROLLMENT_TTL_SECS => {
            return Err(ApiError::bad_request(format!(
                "ttl_seconds must not exceed {MAX_ENROLLMENT_TTL_SECS}"
            )));
        }
        Some(secs) => secs,
    };
    let (token, record) = {
        let guard = state
            .enrollment
            .write()
            .map_err(|_| ApiError::internal("enrollment state unavailable"))?;
        guard
            .issue_token(&req.label, &caller.principal_id, ttl_secs, unix_now())
            .map_err(map_secrets_error)?
    };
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
            .map_err(|_| ApiError::internal("enrollment state unavailable"))?;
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
            .map_err(|_| ApiError::internal("enrollment state unavailable"))?;
        guard.revoke_token(&id).map_err(map_secrets_error)?
    };
    Ok(no_store_json(
        StatusCode::OK,
        EnrollmentTokenSummary::from(record),
    ))
}

async fn enroll_agent(State(state): State<AuthApiState>, body: Body) -> Result<Response, ApiError> {
    let req: EnrollAgentRequest = read_json_body(body, MAX_REQUEST_BYTES).await?;
    let now = unix_now();
    let not_before = req.not_before_unix.unwrap_or(now);
    let not_after = req
        .not_after_unix
        .unwrap_or_else(|| now.saturating_add(DEFAULT_CERT_TTL_SECS));
    let cert = {
        let guard = state
            .enrollment
            .write()
            .map_err(|_| ApiError::internal("enrollment state unavailable"))?;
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
            .map_err(|_| ApiError::internal("enrollment state unavailable"))?;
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
    let cert = {
        let guard = state
            .enrollment
            .write()
            .map_err(|_| ApiError::internal("enrollment state unavailable"))?;
        guard
            .revoke_agent_cert(&asset_id, unix_now())
            .map_err(map_secrets_error)?
    };
    Ok(no_store_json(StatusCode::OK, cert))
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct AuthenticatedCaller {
    principal_id: String,
    username: String,
    role: Role,
    auth_kind: AuthKind,
}

fn extract_bearer(headers: &HeaderMap) -> Option<&str> {
    headers
        .get(http::header::AUTHORIZATION)
        .and_then(|val| val.to_str().ok())
        .and_then(|raw| raw.strip_prefix("Bearer "))
        .filter(|s| !s.is_empty() && !s.chars().any(char::is_whitespace))
}

fn verify_session_token(auth: &AuthService, token: &str) -> Result<Principal, ApiError> {
    auth.validate_session_at(token, unix_now())
        .map_err(|err| match err {
            AuthError::LockPoisoned => ApiError::internal("authentication state unavailable"),
            _ => ApiError::unauthorized("valid session bearer token required"),
        })
}

fn require_caller(
    state: &AuthApiState,
    headers: &HeaderMap,
) -> Result<AuthenticatedCaller, ApiError> {
    let token = extract_bearer(headers)
        .ok_or_else(|| ApiError::unauthorized("valid bearer token required"))?;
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
        .map_err(|_| ApiError::internal("authentication state unavailable"))?;
    let principal = guard
        .validate_session_at(token, unix_now())
        .map_err(|err| match err {
            AuthError::LockPoisoned => ApiError::internal("authentication state unavailable"),
            _ => ApiError::unauthorized("valid bearer token required"),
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
        return Err(ApiError::new(StatusCode::FORBIDDEN, "admin role required"));
    }
    Ok(caller)
}

fn no_store_json<T: Serialize>(status: StatusCode, payload: T) -> Response {
    (
        status,
        [(http::header::CACHE_CONTROL, "no-store")],
        Json(payload),
    )
        .into_response()
}

async fn read_json_body<T: DeserializeOwned>(body: Body, limit: usize) -> Result<T, ApiError> {
    let bytes = to_bytes(body, limit)
        .await
        .map_err(|_| ApiError::new(StatusCode::PAYLOAD_TOO_LARGE, "request body too large"))?;
    let Json(parsed) =
        Json::<T>::from_bytes(&bytes).map_err(|err| ApiError::bad_request(err.to_string()))?;
    Ok(parsed)
}

#[derive(Debug)]
struct ApiError {
    status: StatusCode,
    message: String,
}

impl ApiError {
    fn new(status: StatusCode, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
        }
    }

    fn unauthorized(message: impl Into<String>) -> Self {
        Self::new(StatusCode::UNAUTHORIZED, message)
    }

    fn bad_request(message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, message)
    }

    fn internal(message: impl Into<String>) -> Self {
        Self::new(StatusCode::INTERNAL_SERVER_ERROR, message)
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (
            self.status,
            [(http::header::CACHE_CONTROL, "no-store")],
            Json(ErrorBody {
                error: self.message,
            }),
        )
            .into_response()
    }
}

fn map_login_error(err: AuthError) -> ApiError {
    match err {
        AuthError::InvalidCredentials | AuthError::UserDisabled | AuthError::UserNotFound(_) => {
            ApiError::unauthorized("invalid credentials")
        }
        AuthError::LockPoisoned | AuthError::CryptoFailed | AuthError::InvalidDuration => {
            ApiError::internal("authentication service error")
        }
        other => ApiError::unauthorized(other.to_string()),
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
    ApiError::new(status, err.to_string())
}
