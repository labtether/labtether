//! `/api/v2/assets/{id}` detail and iOS system-operations sub-routes
//! (processes, services, disks, network, packages, cron, users).

use axum::Json;
use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::HeaderMap;
use labtether_hub_db::StoredAsset;
use labtether_protocol::canonical_enrollment_asset_id;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::access;
use crate::http_util::{ApiError, finish_or_continue, read_json_body, require_bearer};

use super::{MAX_REQUEST_BYTES, ParityApiState};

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
    let connected = state.devices.is_connected(&asset.asset_id);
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
    read_from_device(
        &state,
        &headers,
        &asset_id,
        "list its processes",
        "sysop.processes",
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
    let change = DeviceChange {
        audit_action: "process.kill",
        doing: format!("stop process {}", req.pid),
        command: format!("sysop.process.kill:{}:{signal}", req.pid),
    };
    change_device(state, asset, change).await
}

pub(super) async fn list_asset_services(
    State(state): State<ParityApiState>,
    Path(asset_id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    read_from_device(
        &state,
        &headers,
        &asset_id,
        "list its services",
        "sysop.services",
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
    let audit_action = match act.as_str() {
        "start" => "service.start",
        "stop" => "service.stop",
        _ => "service.restart",
    };
    let change = DeviceChange {
        audit_action,
        doing: format!("{act} {svc}"),
        command: format!("sysop.service.{act}:{svc}"),
    };
    change_device(state, asset, change).await
}

pub(super) async fn list_asset_disks(
    State(state): State<ParityApiState>,
    Path(asset_id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    read_from_device(&state, &headers, &asset_id, "list its disks", "sysop.disks").await
}

pub(super) async fn list_asset_network(
    State(state): State<ParityApiState>,
    Path(asset_id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    read_from_device(
        &state,
        &headers,
        &asset_id,
        "list its network interfaces",
        "sysop.network",
    )
    .await
}

pub(super) async fn list_asset_packages(
    State(state): State<ParityApiState>,
    Path(asset_id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    read_from_device(
        &state,
        &headers,
        &asset_id,
        "list its packages",
        "sysop.packages.installed",
    )
    .await
}

pub(super) async fn list_asset_upgradable_packages(
    State(state): State<ParityApiState>,
    Path(asset_id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    read_from_device(
        &state,
        &headers,
        &asset_id,
        "check for updates",
        "sysop.packages.upgradable",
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
            || trimmed.contains(',')
            || trimmed.chars().any(char::is_control)
        {
            return Err(ApiError::bad_request("invalid package name"));
        }
    }
    let names: Vec<&str> = req.packages.iter().map(|name| name.trim()).collect();
    let change = DeviceChange {
        audit_action: if act == "install" {
            "packages.install"
        } else {
            "packages.update"
        },
        doing: format!("{act} {}", names.join(", ")),
        command: format!("sysop.packages.{act}:{}", names.join(",")),
    };
    change_device(state, asset, change).await
}

pub(super) async fn list_asset_cron(
    State(state): State<ParityApiState>,
    Path(asset_id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    read_from_device(
        &state,
        &headers,
        &asset_id,
        "list its cron jobs",
        "sysop.cron",
    )
    .await
}

pub(super) async fn list_asset_users(
    State(state): State<ParityApiState>,
    Path(asset_id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    read_from_device(&state, &headers, &asset_id, "list its users", "sysop.users").await
}

async fn read_from_device(
    state: &ParityApiState,
    headers: &HeaderMap,
    asset_id: &str,
    doing: &str,
    command: &str,
) -> Result<Json<Value>, ApiError> {
    require_bearer(&state.api_tokens, headers)?;
    let asset = require_stored_asset(state, asset_id).await?;
    let data = state.devices.read(&asset.asset_id, doing, command).await?;
    Ok(Json(json!({ "data": data })))
}

struct DeviceChange {
    audit_action: &'static str,
    /// Completes "nas01 could not …".
    doing: String,
    command: String,
}

/// Changes something on a device and writes the outcome to the audit log.
///
/// Slow work goes on after the answer `{"status":"running"}`.
async fn change_device(
    state: ParityApiState,
    asset: StoredAsset,
    change: DeviceChange,
) -> Result<Json<Value>, ApiError> {
    let actor = access::actor();
    let work = async move {
        let result = state
            .devices
            .run(&asset.asset_id, &change.doing, &change.command)
            .await;
        let (outcome, detail) = match &result {
            Ok(_) => ("succeeded", change.doing.clone()),
            Err(err) => ("failed", err.to_string()),
        };
        let audit = &state.audit;
        audit
            .record_for(
                &actor,
                change.audit_action,
                &asset.asset_id,
                outcome,
                &detail,
            )
            .await;
        result
    };
    let data = match finish_or_continue(work).await? {
        Some(reply) => {
            let output = reply?.output;
            serde_json::from_str(&output)
                .unwrap_or_else(|_| json!({ "status": "ok", "output": output }))
        }
        None => json!({ "status": "running" }),
    };
    Ok(Json(json!({ "data": data })))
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
