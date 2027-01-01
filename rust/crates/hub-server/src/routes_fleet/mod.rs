//! Authenticated fleet API sub-router for groups, topology, services, actions,
//! schedules, webhooks, update plans, and Hub backup export/restore.

mod actions;
mod device_gone;
mod group_edit;
mod handlers_infra;
mod handlers_ops;
mod models;
mod ownership;
mod pg_sync;
mod pg_webhooks;
mod plan_actions;
mod runs;
mod schedule_edit;
mod schedules;
mod target_changes;
mod targets;
mod topology;
mod validation;
mod webhook_edit;
mod webhooks;

#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, OnceLock, PoisonError, RwLock};

use axum::Router;
use axum::http::HeaderMap;
use axum::routing::{delete, get, patch, post};
use labtether_hub_core::TokenRegistry;
use labtether_hub_core::alerting::AlertingEngine;
use labtether_hub_core::automation::ScheduleManager;
use labtether_hub_core::groups::GroupManager;
use labtether_hub_db::{HubStore, InstanceLock};
use tokio::sync::{Mutex as AsyncMutex, RwLock as AsyncRwLock};

use crate::accounts::Accounts;
use crate::audit_log::AuditLog;
use crate::daemons::scheduler::WebhookDispatcher;
use crate::data_key::KeySlot;
use crate::devices::Devices;
use crate::http_util;
pub use crate::http_util::ErrorBody;
use crate::pg_backing::PgHubRepos;
use crate::restore_hold::RestoreHold;
use crate::routes_admin::highest_suffix;
use crate::topology_edges::TopologyEdges;

use actions::{create_action, delete_action, list_actions, update_action};
use group_edit::{delete_group, update_group};
use handlers_infra::{
    add_group_maintenance, create_group, create_service, end_group_maintenance, list_groups,
    list_services,
};
use handlers_ops::{create_update_plan, export_backup, list_update_plans, restore_backup};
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
use runs::run_action;
use schedule_edit::{create_schedule, delete_schedule, list_schedules, update_schedule};
use schedules::{disable_schedule, enable_schedule, run_schedule_now};
use topology::{create_topology_edge, delete_topology_edge, get_topology, update_topology_edge};
pub(crate) use validation::validate_http_url;
use webhook_edit::{create_webhook, delete_webhook, list_webhooks, update_webhook};
use webhooks::{disable_webhook, enable_webhook, test_webhook};

pub(super) use crate::http_util::{ApiError, read_json_body};

pub(super) const MAX_REQUEST_BYTES: usize = 1024 * 1024;
pub(super) const MAX_BACKUP_BYTES: usize = 16 * 1024 * 1024;

/// Holds webhook secrets, so it has no `Debug`.
#[derive(Default)]
pub(super) struct FleetData {
    next_id: u64,
    pub(super) groups: BTreeMap<String, GroupRecord>,
    pub(super) services: Vec<ServiceRecord>,
    pub(super) actions: BTreeMap<String, SavedActionRecord>,
    pub(super) schedules: Vec<ScheduleRecord>,
    pub(super) webhooks: Vec<WebhookRecord>,
    /// Signing secrets by webhook id. `None` is one that the Hub's key does not open.
    pub(super) webhook_secrets: BTreeMap<String, Option<String>>,
    pub(super) update_plans: Vec<UpdatePlanRecord>,
}

impl FleetData {
    pub(super) fn next_prefixed_id(&mut self, prefix: &str) -> String {
        self.next_id += 1;
        format!("{prefix}-{}", self.next_id)
    }

    /// New ids continue after the highest one in use, so an id is never used twice.
    pub(super) fn advance_id_past_existing(&mut self) {
        let windows = self.groups.values().flat_map(|g| &g.maintenance_windows);
        let ids = windows.map(|window| &window.id).chain(self.groups.keys());
        let ids = ids.chain(self.services.iter().map(|item| &item.id));
        let ids = ids.chain(self.actions.keys());
        let ids = ids.chain(self.schedules.iter().map(|item| &item.id));
        let ids = ids.chain(self.webhooks.iter().map(|item| &item.id));
        let highest = highest_suffix(ids.chain(self.update_plans.iter().map(|item| &item.id)));
        self.next_id = self.next_id.max(highest);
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
    pub(super) devices: Devices,
    pub(super) audit: AuditLog,
    pub(super) edges: TopologyEdges,
    /// Alert rules and silences, which can name a group.
    pub(super) alerting: Option<Arc<RwLock<AlertingEngine>>>,
    /// Held while groups change, and while something that names a group or an action is saved.
    /// So two groups cannot get the same name, and nothing is saved for a group or an action
    /// that is going away.
    pub(super) group_changes: Arc<AsyncMutex<()>>,
    pub(super) accounts: Option<Accounts>,
    pub(super) instance_lock: Arc<AsyncMutex<Option<InstanceLock>>>,
    restore_hold: RestoreHold,
    /// Encrypts the signing secrets of webhooks in the database.
    pub(super) key: KeySlot,
    /// Schedules that are running now.
    pub(super) running: Arc<Mutex<BTreeSet<String>>>,
    pub(super) dispatcher: Arc<OnceLock<Result<WebhookDispatcher, String>>>,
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
            ..Self::default()
        }
    }

    pub fn with_pg(mut self, pg: Option<Arc<PgHubRepos>>) -> Self {
        self.pg = pg;
        self
    }

    /// Sends commands through `devices`, and shares the audit log and the topology.
    pub fn with_devices(mut self, devices: Devices, audit: AuditLog, edges: TopologyEdges) -> Self {
        self.devices = devices;
        self.audit = audit;
        self.edges = edges;
        self
    }

    /// Encrypts webhook secrets with `key`, and tells `hold` when a backup is restored.
    pub fn with_key_and_hold(mut self, key: KeySlot, hold: RestoreHold) -> Self {
        self.key = key;
        self.restore_hold = hold;
        self
    }

    /// Shares accounts so schedules and webhooks stop when their creator or API key loses access.
    pub fn with_accounts(mut self, accounts: Accounts) -> Self {
        self.accounts = Some(accounts);
        self
    }

    /// Shares the single-instance database lock so a completed backup restore can release it.
    pub fn with_instance_lock(mut self, lock: Arc<AsyncMutex<Option<InstanceLock>>>) -> Self {
        self.instance_lock = lock;
        self
    }

    pub(super) fn read<T>(&self, look: impl FnOnce(&FleetData) -> T) -> T {
        look(&self.data.read().unwrap_or_else(PoisonError::into_inner))
    }

    pub(super) fn write<T>(&self, change: impl FnOnce(&mut FleetData) -> T) -> T {
        change(&mut self.data.write().unwrap_or_else(PoisonError::into_inner))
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

    pub fn with_alerting(mut self, alerting: Arc<RwLock<AlertingEngine>>) -> Self {
        self.alerting = Some(alerting);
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
        pg_sync::hydrate_fleet_data(pg, &self.key.get(), &mut loaded).await?;
        self.fix_old_targets(&mut loaded).await?;
        if let Some(live) = &self.live_groups {
            pg_sync::fill_live_groups(live, &loaded);
        }
        if let Some(live) = &self.live_schedules {
            pg_sync::fill_live_schedules(&mut *live.write().await, &loaded);
        }
        self.write(|data| *data = loaded);
        Ok(())
    }

    pub(crate) fn seed_demo_data(
        &self,
        groups: Vec<GroupRecord>,
        services: Vec<ServiceRecord>,
        actions: Vec<SavedActionRecord>,
        schedules: Vec<ScheduleRecord>,
        webhooks: Vec<WebhookRecord>,
        update_plans: Vec<UpdatePlanRecord>,
    ) {
        let mut loaded = FleetData {
            groups: groups.into_iter().map(|g| (g.id.clone(), g)).collect(),
            services,
            actions: actions.into_iter().map(|a| (a.id.clone(), a)).collect(),
            schedules,
            webhooks,
            webhook_secrets: BTreeMap::new(),
            update_plans,
            next_id: 0,
        };
        loaded.advance_id_past_existing();
        if let Some(live) = &self.live_groups {
            pg_sync::fill_live_groups(live, &loaded);
        }
        self.write(|data| *data = loaded);
    }

    pub(crate) fn seed_demo_edges(&self, edges: Vec<crate::topology_edges::Edge>) {
        self.edges.replace(edges);
    }
}

/// Returns an authenticated Axum [`Router`] for `/api/v2` fleet management endpoints.
pub fn fleet_router(state: FleetApiState) -> Router {
    Router::new()
        .route("/api/v2/groups", get(list_groups).post(create_group))
        .route(
            "/api/v2/groups/{id}",
            patch(update_group).delete(delete_group),
        )
        .route(
            "/api/v2/groups/{id}/maintenance",
            post(add_group_maintenance),
        )
        .route(
            "/api/v2/groups/{id}/maintenance/{window_id}",
            delete(end_group_maintenance),
        )
        .route("/api/v2/topology", get(get_topology))
        .route("/api/v2/topology/edges", post(create_topology_edge))
        .route(
            "/api/v2/topology/edges/{id}",
            patch(update_topology_edge).delete(delete_topology_edge),
        )
        .route("/api/v2/services", get(list_services).post(create_service))
        .route("/api/v2/actions", get(list_actions).post(create_action))
        .route(
            "/api/v2/actions/{id}",
            patch(update_action).delete(delete_action),
        )
        .route("/api/v2/actions/{id}/run", post(run_action))
        .route(
            "/api/v2/schedules",
            get(list_schedules).post(create_schedule),
        )
        .route(
            "/api/v2/schedules/{id}",
            patch(update_schedule).delete(delete_schedule),
        )
        .route("/api/v2/schedules/{id}/enable", post(enable_schedule))
        .route("/api/v2/schedules/{id}/disable", post(disable_schedule))
        .route("/api/v2/schedules/{id}/run", post(run_schedule_now))
        .route("/api/v2/webhooks", get(list_webhooks).post(create_webhook))
        .route(
            "/api/v2/webhooks/{id}",
            patch(update_webhook).delete(delete_webhook),
        )
        .route("/api/v2/webhooks/{id}/enable", post(enable_webhook))
        .route("/api/v2/webhooks/{id}/disable", post(disable_webhook))
        .route("/api/v2/webhooks/{id}/test", post(test_webhook))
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
