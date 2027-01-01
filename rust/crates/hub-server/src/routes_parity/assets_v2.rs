//! `/api/v2/assets/{id}` detail and iOS system-operations sub-routes
//! (processes, services, disks, network, packages, cron, users).

use axum::Json;
use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, Uri};
use labtether_hub_db::StoredAsset;
use labtether_protocol::canonical_enrollment_asset_id;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::access;
use crate::devices::DeviceError;
use crate::http_util::{ApiError, finish_or_continue, read_json_body, require_bearer};

use crate::ws_broker::CommandReply;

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
    /// The device compares it, because it can give the number to another process.
    #[serde(default)]
    name: String,
    #[serde(default = "default_signal")]
    signal: String,
}

fn default_signal() -> String {
    "term".to_owned()
}

#[derive(Debug, Clone, Deserialize)]
struct PackageActionRequest {
    #[serde(default)]
    packages: Vec<String>,
    /// Update everything. Without it an empty list is a mistake.
    #[serde(default)]
    all: bool,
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

/// `?sort=cpu` or `memory` picks which processes come first.
pub(super) async fn list_asset_processes(
    State(state): State<ParityApiState>,
    Path(asset_id): Path<String>,
    uri: Uri,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let command = match uri.query().unwrap_or_default() {
        "" => "sysop.processes",
        "sort=cpu" => "sysop.processes:cpu",
        "sort=memory" => "sysop.processes:memory",
        _ => return Err(ApiError::bad_request("sort must be cpu or memory")),
    };
    read_from_device(&state, &headers, &asset_id, "list its processes", command).await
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
        return Err(ApiError::bad_request(
            "The first process keeps the device running and cannot be stopped.",
        ));
    }
    let name = req.name.as_str();
    if name.is_empty() || name.len() > 256 || name.chars().any(char::is_control) {
        return Err(ApiError::bad_request("the name of the process is needed"));
    }
    let signal = match req.signal.trim().to_ascii_lowercase().as_str() {
        "term" | "sigterm" => "term",
        "kill" | "sigkill" => "kill",
        _ => return Err(ApiError::bad_request("signal must be term or kill")),
    };
    let change = DeviceChange {
        audit_action: "process.kill",
        doing: format!("stop {name} (process {})", req.pid),
        command: format!("sysop.process.kill:{}:{signal}:{name}", req.pid),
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
    let svc = service_name(&name)?;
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

pub(super) fn service_name(raw: &str) -> Result<&str, ApiError> {
    let name = raw.trim();
    let path = matches!(name, "" | "." | "..") || name.contains('/');
    if path || name.len() > 512 || name.chars().any(char::is_control) {
        return Err(ApiError::bad_request("invalid service name"));
    }
    Ok(name)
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
    let all = act == "update" && req.all && req.packages.is_empty();
    if (req.packages.is_empty() && !all) || req.packages.len() > 128 {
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
    let names: Vec<String> = req
        .packages
        .iter()
        .map(|name| name.trim().to_owned())
        .collect();
    let what = if all {
        "all packages".to_owned()
    } else {
        names.join(", ")
    };
    let device = std::slice::from_ref(&asset.asset_id);
    state.fleet.check_updates_allowed(device)?;
    let changes = state.package_changes.clone();
    changes.begin(&asset, &act, &names)?;
    let change = DeviceChange {
        audit_action: if act == "install" {
            "packages.install"
        } else {
            "packages.update"
        },
        doing: format!("{act} {what}"),
        command: format!("sysop.packages.{act}:{}", names.join(",")),
    };
    let asset_id = asset.asset_id.clone();
    change_device_then(state, asset, change, move |result| {
        changes.finish(&asset_id, result);
    })
    .await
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

pub(super) async fn read_from_device(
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
    change_device_then(state, asset, change, |_| ()).await
}

/// [`change_device`], and `then` with the result even when nobody waits for it any more.
async fn change_device_then(
    state: ParityApiState,
    asset: StoredAsset,
    change: DeviceChange,
    then: impl FnOnce(&Result<CommandReply, DeviceError>) + Send + 'static,
) -> Result<Json<Value>, ApiError> {
    let actor = access::actor();
    let work = async move {
        let result = state
            .devices
            .run(&asset.asset_id, &change.doing, &change.command)
            .await;
        then(&result);
        let (outcome, detail) = match &result {
            Ok(_) => ("succeeded", change.doing.clone()),
            Err(DeviceError::Failed(reason)) => ("failed", reason.clone()),
            Err(err) => {
                let reason = format!("{} could not {}: {err}", asset.name, change.doing);
                ("failed", reason)
            }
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

pub(super) async fn require_stored_asset(
    state: &ParityApiState,
    raw_id: &str,
) -> Result<StoredAsset, ApiError> {
    let canonical = canonical_enrollment_asset_id(raw_id);
    if canonical.is_empty() {
        return Err(ApiError::bad_request("asset id is required"));
    }
    state
        .store
        .get_asset(&canonical)
        .await
        .map_err(|e| ApiError::internal(e.to_string()))?
        .ok_or_else(|| ApiError::not_found(format!("asset '{canonical}' not found")))
}
