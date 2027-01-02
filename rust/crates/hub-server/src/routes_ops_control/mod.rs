//! Authenticated operations control plane sub-router for power management
//! (with maintenance-window guardrails), runtime settings,
//! and staged update rollouts.

mod handlers;
mod models;
mod pg_sync;
mod power;
pub(crate) mod rollout_store;
mod rollouts;

#[cfg(test)]
mod rollout_tests;
#[cfg(test)]
mod test_support;
#[cfg(test)]
mod tests;
mod wake;
#[cfg(test)]
mod wake_tests;

use std::sync::{Arc, PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard};

use axum::Router;
use axum::http::{HeaderMap, StatusCode};
use axum::routing::{get, patch, post};
use labtether_hub_core::TokenRegistry;
use labtether_hub_core::groups::GroupManager;
use labtether_hub_core::operations::{
    OperationsError, PowerController, RuntimeSettingsStore, UpdatePlanner,
};
use labtether_hub_db::MemoryStore;
use labtether_protocol::canonical_enrollment_asset_id;

use crate::audit_log::AuditLog;
use crate::data_key::KeySlot;
use crate::devices::Devices;
use crate::http_util;
pub(super) use crate::http_util::{ApiError, read_json_body, read_optional_json_body};
use crate::pg_backing::PgHubRepos;
use crate::routes_fleet::FleetApiState;
use crate::ws_broker::AgentBroker;

use handlers::{list_settings, update_setting};
pub use models::{
    AdvanceRolloutRequest, CreateRolloutRequest, ErrorBody, PowerActionInput, PowerActionRequest,
    RolloutTargetOutcome, SettingEntry, UpdateSettingRequest,
};
use power::{list_power_requests, submit_power_action};
pub(crate) use rollouts::{AGENT_SCOPE, is_for_agents};
use rollouts::{advance_rollout, create_rollout, list_rollouts};

pub(super) const MAINTENANCE_BLOCK_MESSAGE: &str =
    "A maintenance window blocks power actions on this device.";

/// Shared state backing [`ops_control_router`].
///
/// Uses the concrete domain types exported by `labtether-hub-core`:
/// [`PowerController`], [`RuntimeSettingsStore`], [`UpdatePlanner`], and [`GroupManager`].
#[derive(Clone)]
pub struct OpsControlState {
    api_tokens: Arc<TokenRegistry>,
    power: Arc<RwLock<PowerController>>,
    settings: Arc<RwLock<RuntimeSettingsStore>>,
    updates: Arc<RwLock<UpdatePlanner>>,
    groups: Arc<RwLock<GroupManager>>,
    agents: Arc<AgentBroker>,
    devices: Devices,
    audit: AuditLog,
    /// Knows the maintenance windows that block updates.
    fleet: FleetApiState,
    /// Encrypts recordings, so without it nothing can be recorded.
    key: KeySlot,
    pg: Option<Arc<PgHubRepos>>,
    /// Whether a wake-up packet of the Hub itself reaches the network around it.
    hub_can_wake: bool,
}

impl Default for OpsControlState {
    fn default() -> Self {
        Self::new(
            Arc::new(TokenRegistry::default()),
            Arc::new(RwLock::new(PowerController::new())),
            Arc::new(RwLock::new(RuntimeSettingsStore::new())),
            Arc::new(RwLock::new(UpdatePlanner::new())),
            Arc::new(RwLock::new(GroupManager::new())),
            Arc::new(AgentBroker::default()),
        )
    }
}

impl OpsControlState {
    /// Builds state from explicit shared registries, domain managers, and agent broker.
    pub fn new(
        api_tokens: Arc<TokenRegistry>,
        power: Arc<RwLock<PowerController>>,
        settings: Arc<RwLock<RuntimeSettingsStore>>,
        updates: Arc<RwLock<UpdatePlanner>>,
        groups: Arc<RwLock<GroupManager>>,
        agents: Arc<AgentBroker>,
    ) -> Self {
        Self {
            api_tokens,
            power,
            settings,
            updates,
            groups,
            devices: Devices::new(Arc::clone(&agents), Arc::new(MemoryStore::new())),
            agents,
            audit: AuditLog::default(),
            fleet: FleetApiState::default(),
            key: KeySlot::default(),
            pg: None,
            hub_can_wake: wake::hub_can_send(),
        }
    }

    /// Names devices from the Hub's own list and writes to its shared audit log.
    pub fn with_devices_and_audit(mut self, devices: Devices, audit: AuditLog) -> Self {
        self.devices = devices;
        self.audit = audit;
        self
    }

    #[cfg(test)]
    pub(crate) fn with_hub_that_can_wake(mut self, can: bool) -> Self {
        self.hub_can_wake = can;
        self
    }

    pub fn with_key(mut self, key: KeySlot) -> Self {
        self.key = key;
        self
    }

    /// Keeps updates off devices whose maintenance window blocks them.
    pub fn with_fleet(mut self, fleet: FleetApiState) -> Self {
        self.fleet = fleet;
        self
    }

    pub fn with_pg(mut self, pg: Option<Arc<PgHubRepos>>) -> Self {
        self.pg = pg;
        self
    }

    pub fn pg_repos(&self) -> Option<&Arc<PgHubRepos>> {
        self.pg.as_ref()
    }

    /// Hydrates runtime settings, power audit records, and update rollouts from PostgreSQL.
    pub async fn hydrate_from_pg(&self) -> Result<(), String> {
        let Some(pg) = &self.pg else {
            return Ok(());
        };
        pg_sync::hydrate_ops_control(pg, &self.power, &self.settings, &self.updates).await
    }

    /// Builds fresh in-memory state allowing `api_token` when non-empty.
    pub fn with_token(api_token: &str) -> Self {
        let state = Self::default();
        if !api_token.is_empty() {
            state.allow_token(api_token);
        }
        state
    }

    pub fn allow_token(&self, token: &str) {
        self.api_tokens.allow(token);
    }

    pub fn revoke_token(&self, token: &str) {
        self.api_tokens.revoke(token);
    }

    pub fn api_tokens(&self) -> &Arc<TokenRegistry> {
        &self.api_tokens
    }

    pub fn power(&self) -> &Arc<RwLock<PowerController>> {
        &self.power
    }

    pub fn settings(&self) -> &Arc<RwLock<RuntimeSettingsStore>> {
        &self.settings
    }

    pub fn updates(&self) -> &Arc<RwLock<UpdatePlanner>> {
        &self.updates
    }

    pub fn groups(&self) -> &Arc<RwLock<GroupManager>> {
        &self.groups
    }

    pub fn agents(&self) -> &Arc<AgentBroker> {
        &self.agents
    }
}

/// Returns an authenticated Axum [`Router`] for `/api/v2` operations control plane endpoints.
pub fn ops_control_router(state: OpsControlState) -> Router {
    Router::new()
        .route(
            "/api/v2/assets/{asset_id}/power",
            get(list_power_requests).post(submit_power_action),
        )
        .route("/api/v2/settings", get(list_settings))
        .route("/api/v2/settings/{key}", patch(update_setting))
        .route(
            "/api/v2/updates/rollouts",
            get(list_rollouts).post(create_rollout),
        )
        .route(
            "/api/v2/updates/rollouts/{plan_id}/advance",
            post(advance_rollout),
        )
        .with_state(state)
}

pub(super) fn require_asset_id(raw: &str) -> Result<String, ApiError> {
    let canonical = canonical_enrollment_asset_id(raw);
    if canonical.is_empty() {
        return Err(ApiError::bad_request("missing required asset identifier"));
    }
    Ok(canonical)
}

pub(super) fn require_bearer(state: &OpsControlState, headers: &HeaderMap) -> Result<(), ApiError> {
    http_util::require_bearer(&state.api_tokens, headers)
}

pub(super) fn read_lock<T>(lock: &RwLock<T>) -> RwLockReadGuard<'_, T> {
    lock.read().unwrap_or_else(PoisonError::into_inner)
}

pub(super) fn write_lock<T>(lock: &RwLock<T>) -> RwLockWriteGuard<'_, T> {
    lock.write().unwrap_or_else(PoisonError::into_inner)
}

pub(super) fn map_operations_error(err: OperationsError) -> ApiError {
    let status = match err {
        OperationsError::InvalidMac(_)
        | OperationsError::InvalidInput(_)
        | OperationsError::InvalidAsset
        | OperationsError::SettingValidation { .. } => StatusCode::BAD_REQUEST,
        OperationsError::NotFound(_) => StatusCode::NOT_FOUND,
        OperationsError::Conflict(_) | OperationsError::InvalidTransition { .. } => {
            StatusCode::CONFLICT
        }
    };
    ApiError::new(status, err.to_string())
}
