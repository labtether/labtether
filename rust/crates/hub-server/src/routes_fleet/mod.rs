//! Authenticated fleet API sub-router for groups, topology, services, actions,
//! schedules, webhooks, update plans, and Hub backup export/restore.

mod handlers_infra;
mod handlers_ops;
mod models;
mod pg_sync;
mod plan_actions;
mod validation;

#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::sync::{Arc, RwLock};

use axum::Router;
use axum::http::HeaderMap;
use axum::routing::{get, post};
use labtether_hub_core::TokenRegistry;
use labtether_hub_core::automation::ScheduleManager;
use labtether_hub_core::groups::GroupManager;
use labtether_hub_db::HubStore;
use tokio::sync::RwLock as AsyncRwLock;

use crate::http_util;
pub use crate::http_util::ErrorBody;
use crate::pg_backing::PgHubRepos;

use handlers_infra::{
    add_group_maintenance, create_group, create_service, create_topology_edge, get_topology,
    list_groups, list_services,
};
use handlers_ops::{
    create_action, create_schedule, create_update_plan, create_webhook, export_backup,
    list_actions, list_schedules, list_update_plans, list_webhooks, restore_backup, run_action,
};
pub use models::{
    ActionRunRecord, ActionStep, BackupRestoreResponse, CreateGroupRequest,
    CreateSavedActionRequest, CreateScheduleRequest, CreateServiceRequest,
    CreateTopologyEdgeRequest, CreateUpdatePlanRequest, CreateWebhookRequest,
    GroupMaintenanceRequest, GroupRecord, MaintenanceWindowRecord, SavedActionRecord,
    ScheduleRecord, ServiceRecord, TopologyEdge, TopologySnapshot, UpdatePlanRecord, WebhookRecord,
};
use plan_actions::{
    approve_update_plan, cancel_update_plan, delete_update_plan, execute_update_plan,
    get_update_plan,
};

pub(super) use crate::http_util::{ApiError, read_json_body};

pub(super) const MAX_REQUEST_BYTES: usize = 1024 * 1024;
pub(super) const MAX_BACKUP_BYTES: usize = 16 * 1024 * 1024;

#[derive(Debug, Default)]
pub(super) struct FleetData {
    next_id: u64,
    pub(super) groups: BTreeMap<String, GroupRecord>,
    pub(super) edges: Vec<TopologyEdge>,
    pub(super) services: Vec<ServiceRecord>,
    pub(super) actions: BTreeMap<String, SavedActionRecord>,
    pub(super) action_runs: Vec<ActionRunRecord>,
    pub(super) schedules: Vec<ScheduleRecord>,
    pub(super) webhooks: Vec<WebhookRecord>,
    pub(super) update_plans: Vec<UpdatePlanRecord>,
}

impl FleetData {
    pub(super) fn next_prefixed_id(&mut self, prefix: &str) -> String {
        self.next_id += 1;
        format!("{prefix}-{}", self.next_id)
    }

    pub(super) fn advance_id_past_existing(&mut self) {
        let count = self.groups.len()
            + self.edges.len()
            + self.services.len()
            + self.actions.len()
            + self.schedules.len()
            + self.webhooks.len()
            + self.update_plans.len();
        self.next_id = self.next_id.max(count as u64);
    }
}

/// Self-contained state backing [`fleet_router`].
#[derive(Clone, Default)]
pub struct FleetApiState {
    api_tokens: Arc<TokenRegistry>,
    pub(super) store: Option<Arc<dyn HubStore>>,
    pub(super) pg: Option<Arc<PgHubRepos>>,
    pub(super) live_groups: Option<Arc<RwLock<GroupManager>>>,
    pub(super) live_schedules: Option<Arc<AsyncRwLock<ScheduleManager>>>,
    pub(super) data: Arc<RwLock<FleetData>>,
}

impl FleetApiState {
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

    pub fn with_store(store: Arc<dyn HubStore>, api_token: &str) -> Self {
        let state = Self::with_token(api_token);
        Self {
            store: Some(store),
            ..state
        }
    }

    pub fn with_store_and_tokens(
        store: Option<Arc<dyn HubStore>>,
        api_tokens: Arc<TokenRegistry>,
    ) -> Self {
        Self {
            api_tokens,
            store,
            pg: None,
            live_groups: None,
            live_schedules: None,
            data: Arc::new(RwLock::new(FleetData::default())),
        }
    }

    pub fn with_pg(mut self, pg: Option<Arc<PgHubRepos>>) -> Self {
        self.pg = pg;
        self
    }

    pub fn with_live_managers(
        mut self,
        groups: Arc<RwLock<GroupManager>>,
        schedules: Arc<AsyncRwLock<ScheduleManager>>,
    ) -> Self {
        self.live_groups = Some(groups);
        self.live_schedules = Some(schedules);
        self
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

    pub fn pg_repos(&self) -> Option<&Arc<PgHubRepos>> {
        self.pg.as_ref()
    }

    pub fn set_store(&mut self, store: Arc<dyn HubStore>) {
        self.store = Some(store);
    }

    pub fn set_pg(&mut self, pg: Arc<PgHubRepos>) {
        self.pg = Some(pg);
    }

    /// Hydrates in-memory fleet records from PostgreSQL when a backing pool is configured.
    pub async fn hydrate_from_pg(&self) -> Result<(), String> {
        let Some(pg) = &self.pg else {
            return Ok(());
        };
        let mut loaded = FleetData::default();
        pg_sync::hydrate_fleet_data(pg, &mut loaded).await?;
        let mut guard = self
            .data
            .write()
            .map_err(|_| "fleet state lock poisoned".to_owned())?;
        *guard = loaded;
        Ok(())
    }
}

/// Returns an authenticated Axum [`Router`] for `/api/v2` fleet management endpoints.
pub fn fleet_router(state: FleetApiState) -> Router {
    Router::new()
        .route("/api/v2/groups", get(list_groups).post(create_group))
        .route(
            "/api/v2/groups/{id}/maintenance",
            post(add_group_maintenance),
        )
        .route("/api/v2/topology", get(get_topology))
        .route("/api/v2/topology/edges", post(create_topology_edge))
        .route("/api/v2/services", get(list_services).post(create_service))
        .route("/api/v2/actions", get(list_actions).post(create_action))
        .route("/api/v2/actions/{id}/run", post(run_action))
        .route(
            "/api/v2/schedules",
            get(list_schedules).post(create_schedule),
        )
        .route("/api/v2/webhooks", get(list_webhooks).post(create_webhook))
        .route(
            "/api/v2/updates/plans",
            get(list_update_plans).post(create_update_plan),
        )
        .route(
            "/api/v2/updates/plans/{id}",
            get(get_update_plan).delete(delete_update_plan),
        )
        .route(
            "/api/v2/updates/plans/{id}/approve",
            post(approve_update_plan),
        )
        .route(
            "/api/v2/updates/plans/{id}/execute",
            post(execute_update_plan),
        )
        .route(
            "/api/v2/updates/plans/{id}/cancel",
            post(cancel_update_plan),
        )
        .route("/api/v2/backup/export", get(export_backup))
        .route("/api/v2/backup/restore", post(restore_backup))
        .with_state(state)
}

pub(super) fn require_bearer(state: &FleetApiState, headers: &HeaderMap) -> Result<(), ApiError> {
    http_util::require_bearer(&state.api_tokens, headers)
}
