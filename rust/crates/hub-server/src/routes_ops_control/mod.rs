//! Authenticated operations control plane sub-router for power management
//! (with maintenance-window guardrails), agent file listing, runtime settings,
//! and staged update rollouts.

mod handlers;
mod models;
mod rollouts;

#[cfg(test)]
mod test_support;
#[cfg(test)]
mod tests;

use std::sync::{Arc, PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard};

use axum::body::{Body, to_bytes};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch, post};
use axum::{Json, Router};
use labtether_hub_core::TokenRegistry;
use labtether_hub_core::groups::GroupManager;
use labtether_hub_core::operations::{
    OperationsError, PowerController, RuntimeSettingsStore, UpdatePlanner,
};
use labtether_protocol::canonical_enrollment_asset_id;
use serde::de::DeserializeOwned;

use crate::ws_broker::{AgentBroker, BrokerError};

use handlers::{
    list_files, list_power_requests, list_settings, submit_power_action, update_setting,
};
pub use models::{
    AdvanceRolloutRequest, CreateRolloutRequest, ErrorBody, FileListRequest, PowerActionInput,
    PowerActionRequest, RolloutTargetOutcome, SettingEntry, UpdateSettingRequest,
};
use rollouts::{advance_rollout, create_rollout, list_rollouts};

pub(super) const DEFAULT_ACTOR_ID: &str = "api-token";
pub(super) const MAINTENANCE_BLOCK_MESSAGE: &str =
    "Power actions are blocked by an active maintenance window";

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
            agents,
        }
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
        .route("/api/v2/assets/{asset_id}/files/list", post(list_files))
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

pub(super) async fn read_optional_json_body<T: DeserializeOwned + Default>(
    body: Body,
    limit: usize,
) -> Result<T, ApiError> {
    let bytes = to_bytes(body, limit)
        .await
        .map_err(|_| ApiError::new(StatusCode::PAYLOAD_TOO_LARGE, "request body too large"))?;
    if bytes.is_empty() {
        return Ok(T::default());
    }
    let Json(parsed) =
        Json::<T>::from_bytes(&bytes).map_err(|err| ApiError::bad_request(err.to_string()))?;
    Ok(parsed)
}

pub(super) fn read_lock<T>(lock: &RwLock<T>) -> RwLockReadGuard<'_, T> {
    lock.read().unwrap_or_else(PoisonError::into_inner)
}

pub(super) fn write_lock<T>(lock: &RwLock<T>) -> RwLockWriteGuard<'_, T> {
    lock.write().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Debug)]
pub(super) struct ApiError {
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

    fn unauthorized() -> Self {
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

pub(super) fn map_broker_error(err: BrokerError) -> ApiError {
    let status = match err {
        BrokerError::InvalidAsset | BrokerError::InvalidTimeout => StatusCode::BAD_REQUEST,
        BrokerError::AgentNotConnected(_) | BrokerError::AgentDisconnected(_) => {
            StatusCode::NOT_FOUND
        }
        BrokerError::DuplicateRequest(_) => StatusCode::CONFLICT,
        BrokerError::QueueFull => StatusCode::SERVICE_UNAVAILABLE,
        BrokerError::CommandTimeout { .. } => StatusCode::GATEWAY_TIMEOUT,
        _ => StatusCode::INTERNAL_SERVER_ERROR,
    };
    ApiError::new(status, err.to_string())
}
