//! Sends alerts and agent connections to webhooks as they happen.

use serde_json::json;
use tokio::sync::broadcast::Receiver;
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::watch;
use tokio::task::JoinHandle;

use crate::devices::Devices;
use crate::routes_fleet::FleetApiState;
use crate::routes_v2_compat::V2CompatState;
use crate::ws_broker::HubEvent;

/// Passes events on until `shutdown` signals `true` or closes.
pub(crate) fn spawn(
    fleet: FleetApiState,
    devices: Devices,
    health_checks: V2CompatState,
    mut events: Receiver<HubEvent>,
    mut shutdown: watch::Receiver<bool>,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            tokio::select! {
                changed = shutdown.changed() => {
                    if changed.is_err() || *shutdown.borrow() {
                        return;
                    }
                }
                event = events.recv() => match event {
                    Ok(event) => pass_on(&fleet, &devices, &health_checks, event).await,
                    Err(RecvError::Lagged(missed)) => {
                        eprintln!("labtether-hub: {missed} events were too fast for webhooks");
                    }
                    Err(RecvError::Closed) => return,
                },
            }
        }
    })
}

async fn pass_on(
    fleet: &FleetApiState,
    devices: &Devices,
    health_checks: &V2CompatState,
    event: HubEvent,
) {
    let (name, asset_id, summary) = match event {
        HubEvent::AlertChanged {
            asset_id,
            active,
            acknowledged,
            summary,
        } => match (active, acknowledged) {
            (true, false) => ("alert.opened", asset_id, Some(summary)),
            (true, true) => return,
            (false, _) => ("alert.resolved", asset_id, Some(summary)),
        },
        HubEvent::AgentConnected { asset_id, .. } => ("agent.connected", asset_id, None),
        HubEvent::AgentDisconnected { asset_id } => ("agent.disconnected", asset_id, None),
        HubEvent::DeviceRemoved { .. }
        | HubEvent::HeartbeatReceived { .. }
        | HubEvent::CommandCompleted { .. } => return,
    };
    let device = match devices.find(&asset_id).await {
        Some(asset) => asset.name,
        None => health_checks
            .health_check_name(&asset_id)
            .unwrap_or_else(|| asset_id.clone()),
    };
    let mut data = json!({ "asset_id": asset_id, "device": device });
    if let Some(summary) = summary {
        data["summary"] = summary.into();
    }
    fleet.send_event(name, &data);
}
