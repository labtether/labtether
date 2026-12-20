//! Canonical `/api/v2` client-compatibility and security-posture sub-router.
//!
//! Serves the exact paths and JSON DTOs expected by `labtether-client-core`,
//! `mobile-ffi`, `cli`, and `ui-desktop` without altering existing fleet or
//! admin routes.

mod handlers;
mod validation;

#[cfg(test)]
mod tests;

use std::sync::{Arc, PoisonError, RwLock};

use axum::body::{Body, to_bytes};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use labtether_client_core::endpoints::{
    AuditEventSummary, ContainerSummary, HealthCheckSummary, ServiceSummary, TopologyEdgeSummary,
};
use labtether_hub_core::TokenRegistry;
use labtether_hub_db::HubStore;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::routes_connectors::ConnectorsApiState;
use handlers::{
    append_audit_event, get_security_posture, list_audit_events, list_containers, list_edges,
    list_synthetic_checks, list_web_services, upsert_container, upsert_edge,
    upsert_synthetic_check, upsert_web_service,
};

/// Hybrid post-quantum TLS 1.3 key exchange group identifier.
pub const PQ_KEY_EXCHANGE_GROUP: &str = "X25519MLKEM768"; // gitleaks:allow
/// AEAD cipher reported for data encrypted at rest.
pub const AT_REST_CIPHER: &str = "AES-256-GCM";

const MAX_REQUEST_BYTES: usize = 1024 * 1024;
pub(super) const MAX_RECORDS: usize = 10_000;
pub(super) const DEFAULT_AUDIT_LIMIT: usize = 200;
pub(super) const MAX_AUDIT_LIMIT: usize = 1_000;
pub(super) const MAX_ID_LEN: usize = 128;
pub(super) const MAX_NAME_LEN: usize = 120;
pub(super) const MAX_FIELD_LEN: usize = 64;
pub(super) const MAX_TARGET_LEN: usize = 255;
pub(super) const MAX_URL_LEN: usize = 4_096;
pub(super) const MAX_PORTS: usize = 256;

/// JSON error envelope returned by the compatibility sub-router.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorBody {
    pub error: String,
}

/// Security posture payload returned by `GET /api/v2/security/posture`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecurityPostureResponse {
    pub pq_tls_enabled: bool,
    pub strict_pq_enforced: bool,
    pub key_exchange_group: String,
    pub at_rest_cipher: String,
}

impl SecurityPostureResponse {
    /// Builds a posture snapshot from the server's active TLS flags.
    pub fn from_tls_flags(tls_enabled: bool, strict_pq: bool) -> Self {
        Self {
            pq_tls_enabled: tls_enabled,
            strict_pq_enforced: tls_enabled && strict_pq,
            key_exchange_group: if tls_enabled {
                PQ_KEY_EXCHANGE_GROUP.to_owned() // gitleaks:allow
            } else {
                String::new()
            },
            at_rest_cipher: AT_REST_CIPHER.to_owned(),
        }
    }
}

#[derive(Debug, Default)]
pub(super) struct CompatRecords {
    next_id: u64,
    pub(super) edges: Vec<TopologyEdgeSummary>,
    pub(super) web_services: Vec<ServiceSummary>,
    pub(super) containers: Vec<ContainerSummary>,
    pub(super) audit_events: Vec<AuditEventSummary>,
    pub(super) synthetic_checks: Vec<HealthCheckSummary>,
    posture: SecurityPostureResponse,
}

impl CompatRecords {
    pub(super) fn next_id(&mut self, prefix: &str) -> String {
        self.next_id = self.next_id.saturating_add(1);
        format!("{prefix}-{}", self.next_id)
    }
}

/// Self-contained thread-safe state backing [`v2_compat_router`].
#[derive(Clone, Default)]
pub struct V2CompatState {
    api_tokens: Arc<TokenRegistry>,
    store: Option<Arc<dyn HubStore>>,
    connectors: Option<ConnectorsApiState>,
    inner: Arc<RwLock<CompatRecords>>,
}

impl V2CompatState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_token(api_token: &str) -> Self {
        let state = Self::new();
        if !api_token.is_empty() {
            state.allow_token(api_token);
        }
        state
    }

    pub fn with_tokens(api_tokens: Arc<TokenRegistry>) -> Self {
        Self::with_dependencies(api_tokens, None, None, false, false)
    }

    pub fn with_tls_posture(api_token: &str, tls_enabled: bool, strict_pq: bool) -> Self {
        let state = Self::with_token(api_token);
        state.set_security_posture(SecurityPostureResponse::from_tls_flags(
            tls_enabled,
            strict_pq,
        ));
        state
    }

    pub fn with_dependencies(
        api_tokens: Arc<TokenRegistry>,
        store: Option<Arc<dyn HubStore>>,
        connectors: Option<ConnectorsApiState>,
        tls_enabled: bool,
        strict_pq: bool,
    ) -> Self {
        let inner = CompatRecords {
            posture: SecurityPostureResponse::from_tls_flags(tls_enabled, strict_pq),
            ..CompatRecords::default()
        };
        Self {
            api_tokens,
            store,
            connectors,
            inner: Arc::new(RwLock::new(inner)),
        }
    }

    pub fn allow_token(&self, token: &str) {
        self.api_tokens.allow(token);
    }

    pub fn revoke_token(&self, token: &str) {
        self.api_tokens.revoke(token);
    }

    pub fn store(&self) -> Option<&Arc<dyn HubStore>> {
        self.store.as_ref()
    }

    pub fn connectors(&self) -> Option<&ConnectorsApiState> {
        self.connectors.as_ref()
    }

    pub fn tls_enabled(&self) -> bool {
        self.read_records(|r| r.posture.pq_tls_enabled)
    }

    pub fn strict_pq(&self) -> bool {
        self.read_records(|r| r.posture.strict_pq_enforced)
    }

    pub fn set_edges(&self, edges: Vec<TopologyEdgeSummary>) {
        self.write_records(|r| r.edges = edges);
    }

    pub fn set_web_services(&self, services: Vec<ServiceSummary>) {
        self.write_records(|r| r.web_services = services);
    }

    pub fn set_containers(&self, containers: Vec<ContainerSummary>) {
        self.write_records(|r| r.containers = containers);
    }

    /// Replaces stored audit events, retaining only the newest [`MAX_RECORDS`] entries.
    pub fn set_audit_events(&self, mut events: Vec<AuditEventSummary>) {
        if events.len() > MAX_RECORDS {
            events.drain(..events.len() - MAX_RECORDS);
        }
        self.write_records(|r| r.audit_events = events);
    }

    pub fn set_synthetic_checks(&self, checks: Vec<HealthCheckSummary>) {
        self.write_records(|r| r.synthetic_checks = checks);
    }

    pub fn set_security_posture(&self, posture: SecurityPostureResponse) {
        self.write_records(|r| r.posture = posture);
    }

    pub fn edges(&self) -> Vec<TopologyEdgeSummary> {
        self.read_records(|r| r.edges.clone())
    }

    pub fn web_services(&self) -> Vec<ServiceSummary> {
        self.read_records(|r| r.web_services.clone())
    }

    pub fn containers(&self) -> Vec<ContainerSummary> {
        self.read_records(|r| r.containers.clone())
    }

    pub fn audit_events(&self) -> Vec<AuditEventSummary> {
        self.read_records(|r| r.audit_events.clone())
    }

    pub fn synthetic_checks(&self) -> Vec<HealthCheckSummary> {
        self.read_records(|r| r.synthetic_checks.clone())
    }

    pub fn security_posture(&self) -> SecurityPostureResponse {
        self.read_records(|r| r.posture.clone())
    }

    pub(super) fn read_records<T>(&self, f: impl FnOnce(&CompatRecords) -> T) -> T {
        f(&self.inner.read().unwrap_or_else(PoisonError::into_inner))
    }

    pub(super) fn write_records<T>(&self, f: impl FnOnce(&mut CompatRecords) -> T) -> T {
        f(&mut self.inner.write().unwrap_or_else(PoisonError::into_inner))
    }
}

/// Mounts authenticated `/api/v2` compatibility and security-posture routes.
pub fn v2_compat_router(state: V2CompatState) -> Router {
    Router::new()
        .route("/api/v2/edges", get(list_edges).post(upsert_edge))
        .route(
            "/api/v2/web-services",
            get(list_web_services).post(upsert_web_service),
        )
        .route(
            "/api/v2/containers",
            get(list_containers).post(upsert_container),
        )
        .route(
            "/api/v2/audit/events",
            get(list_audit_events).post(append_audit_event),
        )
        .route(
            "/api/v2/synthetic-checks",
            get(list_synthetic_checks).post(upsert_synthetic_check),
        )
        .route("/api/v2/security/posture", get(get_security_posture))
        .with_state(state)
}

pub(super) struct ApiError(StatusCode, String);

impl ApiError {
    fn unauthorized() -> Self {
        Self(
            StatusCode::UNAUTHORIZED,
            "valid bearer token required".into(),
        )
    }

    pub(super) fn bad(message: impl Into<String>) -> Self {
        Self(StatusCode::BAD_REQUEST, message.into())
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.0, Json(ErrorBody { error: self.1 })).into_response()
    }
}

pub(super) fn require_bearer(state: &V2CompatState, headers: &HeaderMap) -> Result<(), ApiError> {
    let token = headers
        .get(header::AUTHORIZATION)
        .and_then(|val| val.to_str().ok())
        .and_then(|raw| raw.strip_prefix("Bearer "))
        .filter(|s| !s.is_empty())
        .ok_or_else(ApiError::unauthorized)?;
    state
        .api_tokens
        .verify(token)
        .map_err(|_| ApiError::unauthorized())
}

pub(super) async fn read_json_body<T: DeserializeOwned>(body: Body) -> Result<T, ApiError> {
    let bytes = to_bytes(body, MAX_REQUEST_BYTES).await.map_err(|_| {
        ApiError(
            StatusCode::PAYLOAD_TOO_LARGE,
            "request body too large".into(),
        )
    })?;
    let Json(parsed) =
        Json::<T>::from_bytes(&bytes).map_err(|err| ApiError::bad(err.to_string()))?;
    Ok(parsed)
}

pub(super) fn upsert_item<T: Clone>(
    items: &mut Vec<T>,
    record: T,
    matches: impl Fn(&T) -> bool,
) -> Result<(StatusCode, Json<T>), ApiError> {
    if let Some(existing) = items.iter_mut().find(|item| matches(item)) {
        *existing = record.clone();
        return Ok((StatusCode::CREATED, Json(record)));
    }
    if items.len() >= MAX_RECORDS {
        return Err(ApiError(
            StatusCode::INSUFFICIENT_STORAGE,
            "record limit reached".into(),
        ));
    }
    items.push(record.clone());
    Ok((StatusCode::CREATED, Json(record)))
}
