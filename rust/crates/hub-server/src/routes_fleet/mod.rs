//! Authenticated fleet API sub-router for groups, topology, services, actions,
//! schedules, webhooks, update plans, and Hub backup export/restore.

mod handlers_infra;
mod handlers_ops;
mod models;
mod validation;

#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::sync::{Arc, RwLock};

use axum::body::{Body, to_bytes};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use labtether_hub_core::TokenRegistry;
use labtether_hub_db::HubStore;
use serde::de::DeserializeOwned;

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
    CreateTopologyEdgeRequest, CreateUpdatePlanRequest, CreateWebhookRequest, ErrorBody,
    GroupMaintenanceRequest, GroupRecord, MaintenanceWindowRecord, SavedActionRecord,
    ScheduleRecord, ServiceRecord, TopologyEdge, TopologySnapshot, UpdatePlanRecord, WebhookRecord,
};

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
}

/// Self-contained state backing [`fleet_router`].
#[derive(Clone, Default)]
pub struct FleetApiState {
    api_tokens: Arc<TokenRegistry>,
    pub(super) store: Option<Arc<dyn HubStore>>,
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
            data: Arc::new(RwLock::new(FleetData::default())),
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

    pub fn set_store(&mut self, store: Arc<dyn HubStore>) {
        self.store = Some(store);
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
        .route("/api/v2/backup/export", get(export_backup))
        .route("/api/v2/backup/restore", post(restore_backup))
        .with_state(state)
}

#[derive(Debug)]
pub(super) struct ApiError {
    status: StatusCode,
    message: String,
}

impl ApiError {
    pub(super) fn new(status: StatusCode, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
        }
    }

    pub(super) fn unauthorized() -> Self {
        Self::new(StatusCode::UNAUTHORIZED, "valid bearer token required")
    }

    pub(super) fn bad_request(message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, message)
    }

    pub(super) fn not_found(message: impl Into<String>) -> Self {
        Self::new(StatusCode::NOT_FOUND, message)
    }

    pub(super) fn conflict(message: impl Into<String>) -> Self {
        Self::new(StatusCode::CONFLICT, message)
    }

    pub(super) fn internal(message: impl Into<String>) -> Self {
        Self::new(StatusCode::INTERNAL_SERVER_ERROR, message)
    }

    pub(super) fn unavailable(message: impl Into<String>) -> Self {
        Self::new(StatusCode::SERVICE_UNAVAILABLE, message)
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (
            self.status,
            Json(ErrorBody {
                error: self.message,
            }),
        )
            .into_response()
    }
}

pub(super) fn require_bearer(state: &FleetApiState, headers: &HeaderMap) -> Result<(), ApiError> {
    let token = headers
        .get(http::header::AUTHORIZATION)
        .and_then(|val| val.to_str().ok())
        .and_then(|raw| raw.strip_prefix("Bearer "))
        .filter(|s| !s.is_empty())
        .ok_or_else(ApiError::unauthorized)?;
    state
        .api_tokens
        .verify(token)
        .map_err(|_| ApiError::unauthorized())
}

pub(super) async fn read_json_body<T: DeserializeOwned>(
    body: Body,
    limit: usize,
) -> Result<T, ApiError> {
    let bytes = to_bytes(body, limit)
        .await
        .map_err(|_| ApiError::new(StatusCode::PAYLOAD_TOO_LARGE, "request body too large"))?;
    let Json(parsed) =
        Json::<T>::from_bytes(&bytes).map_err(|err| ApiError::bad_request(err.to_string()))?;
    Ok(parsed)
}
