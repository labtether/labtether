//! Handlers for power management, agent file listing, and runtime settings.

use std::time::Duration;

use axum::Json;
use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use labtether_hub_core::operations::{
    POWER_CAPABILITY, PowerAction, PowerRequest, PowerRequestStatus, PowerTarget, SettingKey,
    SettingSource,
};
use labtether_hub_db::unix_now;
use labtether_protocol::{CommandRequestData, FileListData};

use crate::ws_broker::{AgentBroker, CommandReply};

use super::models::{
    FileListRequest, MAX_MAC_BYTES, MAX_REASON_BYTES, MAX_REQUEST_BYTES, PowerActionRequest,
    SettingEntry, UpdateSettingRequest, validate_file_list_path, validate_timeout_secs,
};
use super::{
    ApiError, DEFAULT_ACTOR_ID, MAINTENANCE_BLOCK_MESSAGE, OpsControlState, map_broker_error,
    map_operations_error, read_json_body, read_lock, require_asset_id, require_bearer, write_lock,
};

pub(super) async fn submit_power_action(
    State(state): State<OpsControlState>,
    Path(asset_id): Path<String>,
    headers: HeaderMap,
    body: Body,
) -> Result<(StatusCode, Json<PowerRequest>), ApiError> {
    require_bearer(&state, &headers)?;
    let req: PowerActionRequest = read_json_body(body, MAX_REQUEST_BYTES).await?;
    let canonical_asset = require_asset_id(&asset_id)?;
    if req.reason.len() > MAX_REASON_BYTES {
        return Err(ApiError::bad_request(
            "reason exceeds maximum allowed length",
        ));
    }
    if req
        .mac_address
        .as_deref()
        .is_some_and(|mac| mac.len() > MAX_MAC_BYTES)
    {
        return Err(ApiError::bad_request(
            "mac_address exceeds maximum allowed length",
        ));
    }

    let action = PowerAction::from(req.action);
    let now = unix_now();
    let blocked_by_maintenance = {
        let groups = read_lock(&state.groups);
        groups
            .is_in_maintenance(&canonical_asset, now)
            .block_power_actions
    };
    let effective_block = matches!(action, PowerAction::Reboot | PowerAction::Shutdown)
        && blocked_by_maintenance
        && !req.force;

    let capabilities = connected_capabilities(&state.agents, &canonical_asset);
    let target = PowerTarget {
        asset_id: canonical_asset,
        block_power_actions: effective_block,
        capabilities,
        mac_address: req.mac_address,
    };

    let request = {
        let mut power = write_lock(&state.power);
        power
            .evaluate(&target, action, DEFAULT_ACTOR_ID, now)
            .map_err(map_operations_error)?
    };

    if let Some(pg) = &state.pg {
        super::pg_sync::persist_power_request(pg, &request).await?;
    }

    if request.status == PowerRequestStatus::Blocked {
        if effective_block {
            return Err(ApiError::conflict(MAINTENANCE_BLOCK_MESSAGE));
        }
        if action == PowerAction::Wake {
            return Err(ApiError::bad_request(request.reason));
        }
        return Err(ApiError::conflict(request.reason));
    }

    Ok((StatusCode::ACCEPTED, Json(request)))
}

pub(super) async fn list_power_requests(
    State(state): State<OpsControlState>,
    Path(asset_id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<Vec<PowerRequest>>, ApiError> {
    require_bearer(&state, &headers)?;
    let canonical_asset = require_asset_id(&asset_id)?;
    let requests = read_lock(&state.power)
        .requests_for_asset(&canonical_asset)
        .into_iter()
        .cloned()
        .collect();
    Ok(Json(requests))
}

pub(super) async fn list_files(
    State(state): State<OpsControlState>,
    Path(asset_id): Path<String>,
    headers: HeaderMap,
    body: Body,
) -> Result<Json<CommandReply>, ApiError> {
    require_bearer(&state, &headers)?;
    let req: FileListRequest = read_json_body(body, MAX_REQUEST_BYTES).await?;
    let canonical_asset = require_asset_id(&asset_id)?;
    validate_file_list_path(&req.path).map_err(ApiError::bad_request)?;
    let timeout_secs = validate_timeout_secs(req.timeout_seconds).map_err(ApiError::bad_request)?;

    let file_list = FileListData {
        request_id: String::new(),
        path: req.path,
        show_hidden: req.show_hidden,
    };
    let payload = serde_json::to_string(&file_list)
        .map_err(|_| ApiError::internal("failed to encode file list request"))?;
    let command = CommandRequestData {
        command: format!("files.list:{payload}"),
        timeout: i64::try_from(timeout_secs).unwrap_or(i64::MAX),
        ..CommandRequestData::default()
    };

    let reply = state
        .agents
        .dispatch_command(&canonical_asset, command, Duration::from_secs(timeout_secs))
        .await
        .map_err(map_broker_error)?;
    Ok(Json(reply))
}

pub(super) async fn list_settings(
    State(state): State<OpsControlState>,
    headers: HeaderMap,
) -> Result<Json<Vec<SettingEntry>>, ApiError> {
    require_bearer(&state, &headers)?;
    let entries = read_lock(&state.settings)
        .list()
        .into_iter()
        .map(SettingEntry::from)
        .collect();
    Ok(Json(entries))
}

pub(super) async fn update_setting(
    State(state): State<OpsControlState>,
    Path(key): Path<String>,
    headers: HeaderMap,
    body: Body,
) -> Result<Json<SettingEntry>, ApiError> {
    require_bearer(&state, &headers)?;
    let setting_key = SettingKey::parse(&key).map_err(map_operations_error)?;
    let req: UpdateSettingRequest = read_json_body(body, MAX_REQUEST_BYTES).await?;
    let now = unix_now();
    let entry = {
        let mut settings = write_lock(&state.settings);
        let record = settings
            .set(
                setting_key,
                req.value,
                SettingSource::Ui,
                DEFAULT_ACTOR_ID,
                now,
            )
            .map_err(map_operations_error)?;
        SettingEntry::from(record)
    };
    if let Some(pg) = &state.pg {
        super::pg_sync::persist_setting(pg, &entry).await?;
    }
    Ok(Json(entry))
}

fn connected_capabilities(agents: &AgentBroker, canonical_asset: &str) -> Vec<String> {
    agents
        .list_connected_agents()
        .into_iter()
        .find(|info| info.asset_id == canonical_asset)
        .map(|info| info.capabilities)
        .unwrap_or_else(|| vec![POWER_CAPABILITY.to_owned()])
}
