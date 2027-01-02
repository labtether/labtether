//! Restart, shut down and wake devices.

use axum::Json;
use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::HeaderMap;
use labtether_hub_core::operations::{
    POWER_CAPABILITY, PowerAction, PowerRequest, PowerRequestStatus, PowerTarget,
};
use labtether_hub_db::unix_now;

use crate::access;
use crate::devices::DeviceError;
use crate::http_util::finish_or_continue;

use super::models::{MAX_MAC_BYTES, MAX_REASON_BYTES, MAX_REQUEST_BYTES, PowerActionRequest};
use super::wake::{self, WakeError};
use super::{
    ApiError, MAINTENANCE_BLOCK_MESSAGE, OpsControlState, map_operations_error, read_json_body,
    read_lock, require_asset_id, require_bearer, write_lock,
};

pub(super) async fn submit_power_action(
    State(state): State<OpsControlState>,
    Path(asset_id): Path<String>,
    headers: HeaderMap,
    body: Body,
) -> Result<Json<PowerRequest>, ApiError> {
    require_bearer(&state, &headers)?;
    let req: PowerActionRequest = read_json_body(body, MAX_REQUEST_BYTES).await?;
    let canonical_asset = require_asset_id(&asset_id)?;
    if req.reason.len() > MAX_REASON_BYTES {
        return Err(ApiError::bad_request(
            "reason exceeds maximum allowed length",
        ));
    }
    let mac_len = req.mac_address.as_deref().map_or(0, str::len);
    if mac_len > MAX_MAC_BYTES {
        return Err(ApiError::bad_request(
            "mac_address exceeds maximum allowed length",
        ));
    }

    let action = PowerAction::from(req.action);
    let now = unix_now();
    let in_maintenance = read_lock(&state.groups)
        .is_in_maintenance(&canonical_asset, now)
        .block_power_actions;
    let blocked = in_maintenance && !req.force && action != PowerAction::Wake;
    let mac_address = match req.mac_address {
        Some(given) => Some(given),
        None if action == PowerAction::Wake => wake::known_mac(&state, &canonical_asset).await,
        None => None,
    };
    let mac_is_known = mac_address.is_some();
    let target = PowerTarget {
        block_power_actions: blocked,
        capabilities: power_capabilities(&state, &canonical_asset),
        mac_address,
        asset_id: canonical_asset,
    };
    let request = write_lock(&state.power)
        .evaluate(&target, action, &access::actor(), now)
        .map_err(map_operations_error)?;

    if request.status == PowerRequestStatus::Blocked {
        save(&state, &request).await?;
        return Err(if blocked {
            ApiError::conflict(MAINTENANCE_BLOCK_MESSAGE)
        } else if action == PowerAction::Wake && mac_is_known {
            ApiError::bad_request("Enter a MAC address such as aa:bb:cc:dd:ee:ff.")
        } else {
            let found = state.devices.find(&request.asset_id).await;
            let name = found.map_or(request.asset_id, |asset| asset.name);
            if action == PowerAction::Wake {
                WakeError::UnknownMac(name).into()
            } else {
                DeviceError::Refused(name).into()
            }
        });
    }
    finish_or_continue(carry_out(state, request))
        .await?
        .unwrap_or_else(|| {
            Err(ApiError::gateway_timeout(
                "The device has not answered yet.",
            ))
        })
        .map(Json)
}

/// Sends the request and records what came of it.
async fn carry_out(
    state: OpsControlState,
    request: PowerRequest,
) -> Result<PowerRequest, ApiError> {
    let asset_id = &request.asset_id;
    let sent = match request.action {
        PowerAction::Wake => {
            let mac = request.mac_address.as_deref().unwrap_or_default();
            wake::send(&state, asset_id, mac)
                .await
                .map_err(ApiError::from)
        }
        PowerAction::Reboot => state
            .devices
            .run(asset_id, "restart", "sysop.power.reboot")
            .await
            .map(|_| String::new())
            .map_err(ApiError::from),
        PowerAction::Shutdown => state
            .devices
            .run(asset_id, "shut down", "sysop.power.shutdown")
            .await
            .map(|_| String::new())
            .map_err(ApiError::from),
    };
    let (status, reason) = match &sent {
        // Nothing answers a wake-up packet, so it is only known to be sent.
        Ok(by) if request.action == PowerAction::Wake => {
            (PowerRequestStatus::Dispatched, by.as_str())
        }
        Ok(_) => (PowerRequestStatus::Succeeded, ""),
        Err(err) => (PowerRequestStatus::Failed, err.message()),
    };
    let done = write_lock(&state.power)
        .record_outcome(&request.request_id, status, reason, unix_now())
        .cloned()
        .map_err(map_operations_error)?;
    save(&state, &done).await?;
    sent.map(|_| done)
}

async fn save(state: &OpsControlState, request: &PowerRequest) -> Result<(), ApiError> {
    if let Some(pg) = &state.pg {
        super::pg_sync::persist_power_request(pg, request).await?;
    }
    let audit = &state.audit;
    audit
        .record_for(
            &request.actor_id,
            &format!("power.{}", request.action.as_str()),
            &request.asset_id,
            request.status.as_str(),
            &request.reason,
        )
        .await;
    Ok(())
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

/// What the connected agent can do.
///
/// A device that is not connected passes here, because sending to it fails with that reason.
fn power_capabilities(state: &OpsControlState, asset_id: &str) -> Vec<String> {
    let agents = state.agents.list_connected_agents();
    let agent = agents.into_iter().find(|info| info.asset_id == asset_id);
    agent.map_or_else(|| vec![POWER_CAPABILITY.to_owned()], |a| a.capabilities)
}
