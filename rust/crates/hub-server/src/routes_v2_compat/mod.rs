//! Canonical `/api/v2` client-compatibility and security-posture sub-router.
//!
//! Serves the exact paths and JSON DTOs expected by `labtether-client-core`,
//! `mobile-ffi`, `cli`, and `ui-desktop` without altering existing fleet or
//! admin routes.

mod containers;
mod handlers;
mod health_check_alerts;
mod health_check_edit;
mod health_checks;
mod pg_sync;
pub(crate) mod validation;
mod web_services;

#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::sync::{Arc, PoisonError, RwLock};

use axum::body::Body;
use axum::http::{HeaderMap, StatusCode};
use axum::routing::{get, patch, post};
use axum::{Json, Router};
use labtether_client_core::endpoints::{ContainerSummary, HealthCheckSummary, ServiceSummary};
use labtether_hub_core::TokenRegistry;
use labtether_hub_core::device_alerts::AlertSuppression;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use tokio::sync::{Mutex as AsyncMutex, MutexGuard};

use crate::audit_log::AuditLog;
use crate::devices::Devices;
use crate::http_util;
pub(super) use crate::http_util::ApiError;
pub use crate::http_util::ErrorBody;
use crate::pg_backing::PgHubRepos;
use crate::routes_connectors::ConnectorsApiState;
use crate::topology_edges::TopologyEdges;
use crate::ws_broker::RealtimeEventBus;

use containers::{list_container_hosts, list_containers, upsert_container};
use handlers::{
    append_audit_event, get_security_posture, list_audit_events, list_edges, upsert_edge,
};
use health_check_alerts::HealthCheckAlertState;
pub use health_check_alerts::{FAILURE_THRESHOLD, HEALTH_CHECK_ALERT_PREFIX, check_alert_id};
use health_check_edit::{
    delete_health_check, disable_health_check, enable_health_check, list_synthetic_checks,
    update_health_check, upsert_synthetic_check,
};
pub use health_checks::CheckResult;
use web_services::{delete_web_service, list_web_services, update_web_service, upsert_web_service};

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
    pub(super) web_services: Vec<ServiceSummary>,
    pub(super) containers: Vec<ContainerSummary>,
    pub(super) synthetic_checks: Vec<HealthCheckSummary>,
    /// The newest result of each check that has run, by check id.
    pub(super) check_results: BTreeMap<String, CheckResult>,
    /// Consecutive failure counts and active/resolved alerts per check id.
    alert_states: BTreeMap<String, HealthCheckAlertState>,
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
    pg: Option<Arc<PgHubRepos>>,
    pub(super) audit: AuditLog,
    pub(super) edges: TopologyEdges,
    pub(super) connectors: ConnectorsApiState,
    pub(super) suppression: AlertSuppression,
    pub(super) events: Option<RealtimeEventBus>,
    /// The devices that a service can run on. `None` outside a whole Hub.
    devices: Option<Devices>,
    /// Services and health checks change one at a time.
    changes: Arc<AsyncMutex<()>>,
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
        Self::with_tokens_and_tls_posture(api_tokens, false, false)
    }

    pub fn with_tls_posture(api_token: &str, tls_enabled: bool, strict_pq: bool) -> Self {
        let state = Self::with_token(api_token);
        state.set_security_posture(SecurityPostureResponse::from_tls_flags(
            tls_enabled,
            strict_pq,
        ));
        state
    }

    pub fn with_tokens_and_tls_posture(
        api_tokens: Arc<TokenRegistry>,
        tls_enabled: bool,
        strict_pq: bool,
    ) -> Self {
        let inner = CompatRecords {
            posture: SecurityPostureResponse::from_tls_flags(tls_enabled, strict_pq),
            ..CompatRecords::default()
        };
        Self {
            api_tokens,
            inner: Arc::new(RwLock::new(inner)),
            ..Self::default()
        }
    }

    pub fn with_pg(mut self, pg: Option<Arc<PgHubRepos>>) -> Self {
        self.pg = pg;
        self
    }

    /// Reads and writes the Hub's shared audit log instead of a private one.
    pub fn with_audit(mut self, audit: AuditLog) -> Self {
        self.audit = audit;
        self
    }

    /// Refuses a service on a device that is not one of these.
    pub fn with_devices(mut self, devices: Devices) -> Self {
        self.devices = Some(devices);
        self
    }

    /// Lists containers from the configured Docker hosts and shares one set of edges.
    pub fn with_live_data(mut self, connectors: ConnectorsApiState, edges: TopologyEdges) -> Self {
        self.connectors = connectors;
        self.edges = edges;
        self
    }

    /// Connects health check state transitions to alert suppression and live event broadcast.
    pub fn with_alerting(
        mut self,
        suppression: AlertSuppression,
        events: RealtimeEventBus,
    ) -> Self {
        self.suppression = suppression;
        self.events = Some(events);
        self
    }

    pub fn pg_repos(&self) -> Option<&Arc<PgHubRepos>> {
        self.pg.as_ref()
    }

    /// Hydrates web services and synthetic checks from PostgreSQL.
    pub async fn hydrate_from_pg(&self) -> Result<(), String> {
        let Some(pg) = &self.pg else {
            return Ok(());
        };
        let posture = self.security_posture();
        let mut loaded = CompatRecords {
            posture,
            ..CompatRecords::default()
        };
        pg_sync::hydrate_compat_records(pg, &mut loaded).await?;
        self.write_records(|r| *r = loaded);
        Ok(())
    }

    pub fn allow_token(&self, token: &str) {
        self.api_tokens.allow(token);
    }

    pub fn revoke_token(&self, token: &str) {
        self.api_tokens.revoke(token);
    }

    pub fn tls_enabled(&self) -> bool {
        self.read_records(|r| r.posture.pq_tls_enabled)
    }

    pub fn strict_pq(&self) -> bool {
        self.read_records(|r| r.posture.strict_pq_enforced)
    }

    pub fn set_web_services(&self, services: Vec<ServiceSummary>) {
        self.write_records(|r| r.web_services = services);
    }

    pub fn set_containers(&self, containers: Vec<ContainerSummary>) {
        self.write_records(|r| r.containers = containers);
    }

    pub fn set_synthetic_checks(&self, checks: Vec<HealthCheckSummary>) {
        self.write_records(|r| r.synthetic_checks = checks);
    }

    pub fn set_security_posture(&self, posture: SecurityPostureResponse) {
        self.write_records(|r| r.posture = posture);
    }

    pub fn web_services(&self) -> Vec<ServiceSummary> {
        self.read_records(|r| r.web_services.clone())
    }

    /// Held while a device is removed, so that no service is saved for it in between.
    pub(crate) async fn hold_changes(&self) -> MutexGuard<'_, ()> {
        self.changes.lock().await
    }

    /// Drops the services on a removed device from memory and returns their ids. The caller
    /// has changed the database.
    pub(crate) fn forget_device(&self, device: &str) -> Vec<String> {
        self.write_records(|records| {
            records
                .containers
                .retain(|item| item.host_asset_id != device);
            let on_it = |service: &mut ServiceSummary| service.host_asset_id == device;
            let services = records.web_services.extract_if(.., on_it);
            services.map(|service| service.id).collect()
        })
    }

    pub fn containers(&self) -> Vec<ContainerSummary> {
        self.read_records(|r| r.containers.clone())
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
            "/api/v2/web-services/{id}",
            patch(update_web_service).delete(delete_web_service),
        )
        .route(
            "/api/v2/containers",
            get(list_containers).post(upsert_container),
        )
        .route("/api/v2/containers/hosts", get(list_container_hosts))
        .route(
            "/api/v2/audit/events",
            get(list_audit_events).post(append_audit_event),
        )
        .route(
            "/api/v2/synthetic-checks",
            get(list_synthetic_checks).post(upsert_synthetic_check),
        )
        .route(
            "/api/v2/synthetic-checks/{id}",
            patch(update_health_check).delete(delete_health_check),
        )
        .route(
            "/api/v2/synthetic-checks/{id}/enable",
            post(enable_health_check),
        )
        .route(
            "/api/v2/synthetic-checks/{id}/disable",
            post(disable_health_check),
        )
        .route("/api/v2/security/posture", get(get_security_posture))
        .with_state(state)
}

pub(super) fn require_bearer(state: &V2CompatState, headers: &HeaderMap) -> Result<(), ApiError> {
    http_util::require_bearer(&state.api_tokens, headers)
}

pub(super) async fn read_json_body<T: DeserializeOwned>(body: Body) -> Result<T, ApiError> {
    http_util::read_json_body(body, MAX_REQUEST_BYTES).await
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
        return Err(ApiError::insufficient_storage("record limit reached"));
    }
    items.push(record.clone());
    Ok((StatusCode::CREATED, Json(record)))
}
