//! Removes a device that is gone for good: its access, its record and everything that is only
//! about it. The audit log, incidents, recordings and power requests stay.

use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use labtether_hub_db::pg_device_removal::{self, PgDeviceRemoval};
use labtether_hub_db::{StoredAsset, unix_now};
use serde_json::json;

use crate::access;
use crate::agent_access;
use crate::app_state::AppState;
use crate::devices::UNKNOWN_DEVICE;
use crate::edits::{finish, not_saved};
use crate::http_util::{ApiError, extract_bearer};
use crate::ws_broker::HubEvent;

pub(crate) async fn remove_device(
    State(state): State<AppState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    let token = extract_bearer(&headers).ok_or_else(ApiError::unauthorized)?;
    let known = state.api_tokens().verify(token);
    known.map_err(|_| ApiError::unauthorized())?;
    let actor = access::actor();
    finish(async move { state.remove_device(&id, &actor).await }).await?;
    Ok(StatusCode::NO_CONTENT)
}

impl AppState {
    async fn remove_device(&self, id: &str, actor: &str) -> Result<(), ApiError> {
        // Nothing may be written about the device until all of it is gone. The order is the
        // same as in every other place that holds two of these.
        let _nothing_is_recorded = self.engine().removing().await;
        let _groups = self.fleet().hold_changes().await;
        let _rules = self.admin().hold_changes().await;
        let _services = self.v2_compat().hold_changes().await;
        let _channels = self.notifications().hold_changes().await;
        let _joining = self.access().hold_changes().await;

        let device = self.devices().find(id).await;
        let device = device.ok_or_else(|| ApiError::not_found("This device does not exist."))?;
        self.check_removable(&device)?;
        self.take_out(&device).await?;

        let audit = self.audit();
        audit
            .record_for(
                actor,
                "device.remove",
                &device.asset_id,
                "applied",
                &device.name,
            )
            .await;
        Ok(())
    }

    /// Refuses a device that would be back in a moment, or that is at work.
    fn check_removable(&self, device: &StoredAsset) -> Result<(), ApiError> {
        let (id, name) = (device.asset_id.as_str(), &device.name);
        if let Some((product, connection)) = self.connections().origin_of(id) {
            return Err(ApiError::conflict(format!(
                "{name} comes from the {product} connection {connection}. Remove it there, or \
                 remove the connection in Settings."
            )));
        }
        if let Some(host) = self.connectors().docker_host_of(id) {
            return Err(ApiError::conflict(format!(
                "{name} comes from the Docker host {host}. Remove that host under Containers."
            )));
        }
        if self.devices().is_connected(id) {
            return Err(ApiError::conflict(format!(
                "{name} is connected now. Uninstall or stop its agent first, then remove it."
            )));
        }
        if self.ops_control().is_updating(id) {
            return Err(ApiError::conflict(format!(
                "An update of {name} is running. Remove the device when it has ended."
            )));
        }
        Ok(())
    }

    /// Deletes the device in the database, all or nothing, and then in memory.
    async fn take_out(&self, device: &StoredAsset) -> Result<(), ApiError> {
        let (id, now) = (device.asset_id.as_str(), unix_now());
        let gone = format!("{}{UNKNOWN_DEVICE}", device.name);
        let shut_out = self.access().shut_out(id, now).map_err(not_saved)?;
        let targets = self.fleet().targets_without(id, &gone);
        let channels = self.notifications().devices_without(id, &gone);
        let alerts = self.store().list_alerts().await.map_err(not_saved)?;
        let had_alert = alerts.iter().any(|a| a.asset_id == id && a.active);

        if let Some(pg) = self.pg_repos() {
            let removal = PgDeviceRemoval {
                asset_id: id.to_owned(),
                now_unix: now,
                shut_out: shut_out.as_ref().map(agent_access::row),
                targets: targets.rows(),
                channel_devices: channels
                    .iter()
                    .map(|(channel, devices)| (channel.clone(), json!(devices)))
                    .collect(),
                empty_rollouts: self.ops_control().rollouts_only_for(id),
            };
            let removed = pg_device_removal::remove_device(pg.pool(), &removal).await;
            removed.map_err(not_saved)?;
        } else {
            self.store().remove_asset(id).await.map_err(not_saved)?;
        }

        let taken = self.access().take_away(id, shut_out, now);
        taken.map_err(not_saved)?;
        // One that connected while the access was being taken away.
        self.devices().disconnect(id);
        self.fleet().forget_device(id, targets).await;
        self.admin().forget_device(id);
        self.consoles().forget_device(id);
        let services = self.v2_compat().forget_device(id);
        self.parity().forget_device(id, &services);
        self.notifications().set_devices(channels);
        self.ops_control().forget_device(id).await;
        self.engine().details().forget(id);
        if let Ok(mut telemetry) = self.telemetry().write() {
            telemetry.forget_asset(id);
        }

        if had_alert {
            self.events().publish(HubEvent::AlertChanged {
                asset_id: id.to_owned(),
                active: false,
                acknowledged: false,
                summary: format!("{} was removed.", device.name),
            });
        }
        self.events().publish(HubEvent::DeviceRemoved {
            asset_id: id.to_owned(),
        });
        Ok(())
    }
}
