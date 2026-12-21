//! `/api/v2/assets/{id}` detail and iOS system-operations sub-routes
//! (processes, services, disks, network, packages, cron, users).

use std::time::Duration;

use axum::Json;
use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::HeaderMap;
use labtether_hub_db::StoredAsset;
use labtether_protocol::{CommandRequestData, canonical_enrollment_asset_id};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::http_util::{ApiError, read_json_body, require_bearer};

use super::{MAX_REQUEST_BYTES, ParityApiState};

const SYSOP_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, Serialize)]
pub(super) struct AssetDetailResponse {
    #[serde(flatten)]
    asset: StoredAsset,
    connected: bool,
    active_alert: bool,
}

#[derive(Debug, Clone, Deserialize)]
struct KillProcessRequest {
    pid: i64,
    #[serde(default = "default_signal")]
    signal: String,
}

fn default_signal() -> String {
    "term".to_owned()
}

#[derive(Debug, Clone, Deserialize)]
struct PackageActionRequest {
    packages: Vec<String>,
}

pub(super) async fn get_asset_detail(
    State(state): State<ParityApiState>,
    Path(asset_id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<AssetDetailResponse>, ApiError> {
    require_bearer(&state.api_tokens, &headers)?;
    let asset = require_stored_asset(&state, &asset_id).await?;
    let connected = state
        .agents
        .list_connected_agents()
        .iter()
        .any(|a| a.asset_id == asset.asset_id);
    let active_alert = state
        .store
        .get_alert(&asset.asset_id)
        .await
        .ok()
        .flatten()
        .is_some_and(|al| al.active);
    Ok(Json(AssetDetailResponse {
        asset,
        connected,
        active_alert,
    }))
}

pub(super) async fn list_asset_processes(
    State(state): State<ParityApiState>,
    Path(asset_id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    query_sysop(
        &state,
        &headers,
        &asset_id,
        "sysop.processes",
        json!({ "processes": [] }),
    )
    .await
}

pub(super) async fn kill_asset_process(
    State(state): State<ParityApiState>,
    Path(asset_id): Path<String>,
    headers: HeaderMap,
    body: Body,
) -> Result<Json<Value>, ApiError> {
    require_bearer(&state.api_tokens, &headers)?;
    let asset = require_stored_asset(&state, &asset_id).await?;
    let req: KillProcessRequest = read_json_body(body, MAX_REQUEST_BYTES).await?;
    if req.pid <= 1 {
        return Err(ApiError::bad_request("pid must be greater than 1"));
    }
    let signal = req.signal.trim().to_ascii_lowercase();
    if !matches!(signal.as_str(), "term" | "sigterm" | "kill" | "sigkill") {
        return Err(ApiError::bad_request("signal must be term or kill"));
    }
    dispatch_sysop_or_fallback(
        &state,
        &asset.asset_id,
        format!("sysop.process.kill:{}:{signal}", req.pid),
        json!({ "pid": req.pid, "signal": signal, "status": "queued" }),
    )
    .await
}

pub(super) async fn list_asset_services(
    State(state): State<ParityApiState>,
    Path(asset_id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    query_sysop(
        &state,
        &headers,
        &asset_id,
        "sysop.services",
        json!({ "services": [] }),
    )
    .await
}

pub(super) async fn asset_service_action(
    State(state): State<ParityApiState>,
    Path((asset_id, name, action)): Path<(String, String, String)>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    require_bearer(&state.api_tokens, &headers)?;
    let asset = require_stored_asset(&state, &asset_id).await?;
    let svc = name.trim();
    if svc.is_empty() || svc == "." || svc == ".." || svc.contains('/') || svc.len() > 512 {
        return Err(ApiError::bad_request("invalid service name"));
    }
    let act = action.trim().to_ascii_lowercase();
    if !matches!(act.as_str(), "start" | "stop" | "restart") {
        return Err(ApiError::bad_request(
            "service action must be start, stop, or restart",
        ));
    }
    dispatch_sysop_or_fallback(
        &state,
        &asset.asset_id,
        format!("sysop.service.{act}:{svc}"),
        json!({ "service": svc, "action": act, "status": "queued" }),
    )
    .await
}

pub(super) async fn list_asset_disks(
    State(state): State<ParityApiState>,
    Path(asset_id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    query_sysop(
        &state,
        &headers,
        &asset_id,
        "sysop.disks",
        json!({ "filesystems": [] }),
    )
    .await
}

pub(super) async fn list_asset_network(
    State(state): State<ParityApiState>,
    Path(asset_id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    query_sysop(
        &state,
        &headers,
        &asset_id,
        "sysop.network",
        json!({ "interfaces": [] }),
    )
    .await
}

pub(super) async fn list_asset_packages(
    State(state): State<ParityApiState>,
    Path(asset_id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    query_sysop(
        &state,
        &headers,
        &asset_id,
        "sysop.packages.installed",
        json!({ "inventory": "installed", "packages": [] }),
    )
    .await
}

pub(super) async fn list_asset_upgradable_packages(
    State(state): State<ParityApiState>,
    Path(asset_id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    query_sysop(
        &state,
        &headers,
        &asset_id,
        "sysop.packages.upgradable",
        json!({ "inventory": "upgradable", "packages": [] }),
    )
    .await
}

pub(super) async fn asset_package_action(
    State(state): State<ParityApiState>,
    Path((asset_id, action)): Path<(String, String)>,
    headers: HeaderMap,
    body: Body,
) -> Result<Json<Value>, ApiError> {
    require_bearer(&state.api_tokens, &headers)?;
    let asset = require_stored_asset(&state, &asset_id).await?;
    let act = action.trim().to_ascii_lowercase();
    if !matches!(act.as_str(), "install" | "update") {
        return Err(ApiError::bad_request(
            "package action must be install or update",
        ));
    }
    let req: PackageActionRequest = read_json_body(body, MAX_REQUEST_BYTES).await?;
    if req.packages.is_empty() || req.packages.len() > 128 {
        return Err(ApiError::bad_request(
            "packages must contain between 1 and 128 entries",
        ));
    }
    for pkg in &req.packages {
        let trimmed = pkg.trim();
        if trimmed.is_empty()
            || trimmed.len() > 128
            || trimmed.starts_with('-')
            || trimmed.chars().any(char::is_control)
        {
            return Err(ApiError::bad_request("invalid package name"));
        }
    }
    dispatch_sysop_or_fallback(
        &state,
        &asset.asset_id,
        format!("sysop.packages.{act}:{}", req.packages.join(",")),
        json!({ "action": act, "packages": req.packages, "status": "queued" }),
    )
    .await
}

pub(super) async fn list_asset_cron(
    State(state): State<ParityApiState>,
    Path(asset_id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    query_sysop(
        &state,
        &headers,
        &asset_id,
        "sysop.cron",
        json!({ "entries": [] }),
    )
    .await
}

pub(super) async fn list_asset_users(
    State(state): State<ParityApiState>,
    Path(asset_id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    query_sysop(
        &state,
        &headers,
        &asset_id,
        "sysop.users",
        json!({ "sessions": [] }),
    )
    .await
}

async fn query_sysop(
    state: &ParityApiState,
    headers: &HeaderMap,
    asset_id: &str,
    command: &str,
    default_data: Value,
) -> Result<Json<Value>, ApiError> {
    require_bearer(&state.api_tokens, headers)?;
    let asset = require_stored_asset(state, asset_id).await?;
    dispatch_sysop_or_fallback(state, &asset.asset_id, command.to_owned(), default_data).await
}

async fn dispatch_sysop_or_fallback(
    state: &ParityApiState,
    asset_id: &str,
    command: String,
    fallback_data: Value,
) -> Result<Json<Value>, ApiError> {
    let connected = state
        .agents
        .list_connected_agents()
        .iter()
        .any(|a| a.asset_id == asset_id);
    if connected {
        let req = CommandRequestData {
            command,
            timeout: SYSOP_TIMEOUT.as_secs() as i64,
            ..CommandRequestData::default()
        };
        if let Ok(reply) = state
            .agents
            .dispatch_command(asset_id, req, SYSOP_TIMEOUT)
            .await
            && let Ok(parsed) = serde_json::from_str::<Value>(&reply.output)
        {
            return Ok(Json(json!({ "data": parsed })));
        }
    }
    Ok(Json(json!({ "data": fallback_data })))
}

async fn require_stored_asset(
    state: &ParityApiState,
    raw_id: &str,
) -> Result<StoredAsset, ApiError> {
    let canonical = canonical_enrollment_asset_id(raw_id);
    if canonical.is_empty() {
        return Err(ApiError::bad_request("asset id is required"));
    }
    let assets = state
        .store
        .list_assets()
        .await
        .map_err(|e| ApiError::internal(e.to_string()))?;
    assets
        .into_iter()
        .find(|a| a.asset_id == canonical)
        .ok_or_else(|| ApiError::not_found(format!("asset '{canonical}' not found")))
}
