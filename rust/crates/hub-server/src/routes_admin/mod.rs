//! Admin, identity, alert policy, log, audit, and health routes for the Rust Hub.

mod accounts;
mod device_gone;
mod handlers;
mod logs;
mod models;
mod pg_sync;
mod rules;
mod silences;
#[cfg(test)]
mod tests;

use std::collections::VecDeque;
use std::sync::{Arc, PoisonError, RwLock};

use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, patch, post, put};
use axum::{Json, Router};
use labtether_hub_core::TokenRegistry;
use labtether_hub_core::alerting::AlertingEngine;
use labtether_hub_db::{HubStore, MemoryStore};
use tokio::sync::Mutex as AsyncMutex;

use crate::accounts::Accounts;
use crate::http_util::{ct_eq, extract_bearer};
use crate::pg_backing::PgHubRepos;
use crate::routes_fleet::FleetApiState;

pub(crate) use logs::{is_level, norm_level};
pub use models::{
    AlertRule, AlertSilence, ApiKeyRecord, AuditEvent, CreateApiKeyRequest, CreateSilenceRequest,
    CreateUserRequest, CreatedApiKey, ErrorResponse, HealthCheck, LogEntry, UserRecord,
    WhoamiResponse,
};

pub(super) const MAX_RECORDS: usize = 10_000;
pub(super) const MAX_LOG_BYTES: usize = 8_192;

/// Shared state for the authenticated admin API sub-router.
#[derive(Clone)]
pub struct AdminApiState {
    token: Arc<str>,
    api_tokens: Option<Arc<TokenRegistry>>,
    pub(super) principal: Arc<str>,
    pub(super) role: Arc<str>,
    pub(super) store: Arc<dyn HubStore>,
    pub(super) pg: Option<Arc<PgHubRepos>>,
    pub(super) alerting: Option<Arc<RwLock<AlertingEngine>>>,
    pub(super) accounts: Accounts,
    pub(super) fleet: Option<FleetApiState>,
    /// Alert rules change one at a time.
    pub(super) rule_changes: Arc<AsyncMutex<()>>,
    pub(super) inner: Arc<RwLock<AdminRecords>>,
}

#[derive(Default)]
pub(super) struct AdminRecords {
    next_id: u64,
    pub(super) rules: Vec<AlertRule>,
    pub(super) silences: Vec<AlertSilence>,
    pub(super) logs: VecDeque<LogEntry>,
}

impl AdminRecords {
    pub(super) fn id(&mut self, prefix: &str) -> String {
        self.next_id = self.next_id.saturating_add(1);
        format!("{prefix}-{}", self.next_id)
    }

    /// Continues numbering after the stored records, so a new id never replaces an old record.
    pub(super) fn advance_id_past_existing(&mut self) {
        let ids = self.rules.iter().map(|rule| &rule.id);
        let ids = ids.chain(self.silences.iter().map(|silence| &silence.id));
        let highest = highest_suffix(ids.chain(self.logs.iter().map(|log| &log.id)));
        self.next_id = self.next_id.max(highest);
    }
}

impl AdminApiState {
    pub fn new(store: Arc<dyn HubStore>, bearer_token: impl Into<String>) -> Self {
        Self::with_principal(store, bearer_token, "admin-token", "admin")
    }

    pub fn with_principal(
        store: Arc<dyn HubStore>,
        bearer_token: impl Into<String>,
        principal_id: impl Into<String>,
        role: impl Into<String>,
    ) -> Self {
        let r = role.into().trim().to_ascii_lowercase();
        let norm = if matches!(r.as_str(), "owner" | "admin" | "operator") {
            r
        } else {
            "viewer".into()
        };
        Self {
            token: Arc::from(bearer_token.into()),
            api_tokens: None,
            principal: Arc::from(principal_id.into()),
            role: Arc::from(norm),
            store,
            pg: None,
            alerting: None,
            accounts: Accounts::default(),
            fleet: None,
            rule_changes: Arc::default(),
            inner: Arc::new(RwLock::new(AdminRecords::default())),
        }
    }

    pub fn with_tokens_and_pg(
        mut self,
        api_tokens: Arc<TokenRegistry>,
        pg: Option<Arc<PgHubRepos>>,
        alerting: Arc<RwLock<AlertingEngine>>,
        accounts: Accounts,
    ) -> Self {
        self.api_tokens = Some(api_tokens);
        self.pg = pg;
        self.alerting = Some(alerting);
        self.accounts = accounts;
        self
    }

    /// Disables schedules and webhooks created by a user or API key when access is removed.
    pub fn with_fleet(mut self, fleet: FleetApiState) -> Self {
        self.fleet = Some(fleet);
        self
    }

    pub(crate) fn seed_demo_records(
        &self,
        rules: Vec<AlertRule>,
        silences: Vec<AlertSilence>,
        logs: Vec<LogEntry>,
    ) {
        let mut guard = self.inner.write().unwrap_or_else(PoisonError::into_inner);
        guard.rules = rules;
        guard.silences = silences;
        guard.logs = logs.into();
        guard.advance_id_past_existing();
    }

    pub fn in_memory(bearer_token: impl Into<String>) -> Self {
        Self::new(Arc::new(MemoryStore::new()), bearer_token)
    }

    pub fn store(&self) -> &Arc<dyn HubStore> {
        &self.store
    }

    pub fn pg_repos(&self) -> Option<&Arc<PgHubRepos>> {
        self.pg.as_ref()
    }

    /// Hydrates alert rules, silences and logs from PostgreSQL.
    pub async fn hydrate_from_pg(&self) -> Result<(), String> {
        let Some(pg) = &self.pg else {
            return Ok(());
        };
        let mut loaded = AdminRecords::default();
        pg_sync::hydrate_admin_records(pg, &mut loaded, self.alerting.as_deref()).await?;
        let devices = self.store.list_assets().await;
        let devices = devices.map_err(|err| format!("hydrate logs: {err}"))?;
        loaded.logs = pg_sync::newest_logs(pg, &devices).await?;
        loaded.advance_id_past_existing();
        self.resume_alerts().await?;
        let mut guard = self
            .inner
            .write()
            .map_err(|_| "admin state lock poisoned".to_owned())?;
        *guard = loaded;
        Ok(())
    }

    /// Tells the rules which alerts are open since before the Hub stopped.
    async fn resume_alerts(&self) -> Result<(), String> {
        let Some(alerting) = &self.alerting else {
            return Ok(());
        };
        let alerts = self.store.list_alerts().await;
        let alerts = alerts.map_err(|err| format!("hydrate open alerts: {err}"))?;
        let mut engine = alerting.write().unwrap_or_else(PoisonError::into_inner);
        for alert in alerts.iter().filter(|alert| alert.active) {
            let started = alert.started_unix.unwrap_or(alert.updated_unix);
            engine.resume(&alert.asset_id, &alert.summary, started);
        }
        Ok(())
    }

    pub(super) fn auth(&self, h: &HeaderMap) -> bool {
        let Some(candidate) = extract_bearer(h) else {
            return false;
        };
        if let Some(registry) = &self.api_tokens
            && registry.verify(candidate).is_ok()
        {
            return true;
        }
        let exp = self.token.as_bytes();
        !exp.is_empty() && ct_eq(candidate.as_bytes(), exp)
    }

    pub(super) fn rd(&self, h: &HeaderMap, f: impl FnOnce(&AdminRecords) -> Response) -> Response {
        if !self.auth(h) {
            return err(StatusCode::UNAUTHORIZED, "unauthorized", "bad token");
        }
        self.inner
            .read()
            .map(|g| f(&g))
            .unwrap_or_else(|_| lock_err())
    }
}

/// Mounts authenticated Hub admin, alert policy, log, audit, and health routes.
pub fn admin_router(state: AdminApiState) -> Router {
    Router::new()
        .route("/api/v2/whoami", get(accounts::whoami))
        .route(
            "/api/v2/users",
            get(accounts::list_users).post(accounts::create_user),
        )
        .route("/api/v2/users/{id}/disable", post(accounts::disable_user))
        .route("/api/v2/users/{id}/enable", post(accounts::enable_user))
        .route("/api/v2/users/{id}/role", put(accounts::change_role))
        .route(
            "/api/v2/api-keys",
            get(accounts::list_keys).post(accounts::create_key),
        )
        .route("/api/v2/api-keys/{id}", delete(accounts::delete_key))
        .route(
            "/api/v2/alerts/rules",
            get(rules::list_rules).post(rules::create_rule),
        )
        .route(
            "/api/v2/alerts/rules/{id}",
            patch(rules::update_rule).delete(handlers::delete_rule),
        )
        .route(
            "/api/v2/alerts/silences",
            get(silences::list_silences).post(silences::create_silence),
        )
        .route(
            "/api/v2/alerts/silences/{id}",
            delete(silences::delete_silence),
        )
        .route("/api/v2/logs", get(logs::list_logs).post(logs::ingest_log))
        .route("/api/v2/audit", get(handlers::list_audit))
        .route("/api/v2/health/checks", get(handlers::health_checks))
        .with_state(state)
}

/// Returns the highest number that ends an id such as `rule-12`.
pub(crate) fn highest_suffix<T: AsRef<str>>(ids: impl IntoIterator<Item = T>) -> u64 {
    ids.into_iter()
        .filter_map(|id| id.as_ref().rsplit_once('-')?.1.parse().ok())
        .max()
        .unwrap_or(0)
}

pub(super) fn err(st: StatusCode, code: &str, msg: &str) -> Response {
    (
        st,
        Json(ErrorResponse {
            error: code.into(),
            message: msg.into(),
        }),
    )
        .into_response()
}

pub(super) fn bad(msg: &str) -> Response {
    err(StatusCode::BAD_REQUEST, "bad_request", msg)
}

pub(super) fn lock_err() -> Response {
    err(
        StatusCode::INTERNAL_SERVER_ERROR,
        "storage_error",
        "lock unavailable",
    )
}
