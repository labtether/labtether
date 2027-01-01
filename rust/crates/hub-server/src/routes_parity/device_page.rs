//! What the device view needs besides the lists: the log of one service, and how the latest
//! package change ended. An update can take longer than any answer waits.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use axum::extract::{Path, State};
use axum::http::HeaderMap;
use axum::routing::get;
use axum::{Json, Router};
use labtether_client_core::device_details::PackageChangeRecord;
use labtether_hub_db::{StoredAsset, unix_now};
use serde_json::{Value, json};

use crate::devices::DeviceError;
use crate::http_util::{ApiError, require_bearer};
use crate::ws_broker::CommandReply;

use super::ParityApiState;
use super::assets_v2::{read_from_device, require_stored_asset, service_name};

pub(super) fn routes() -> Router<ParityApiState> {
    Router::new()
        .route("/api/v2/assets/{id}/services/{name}/logs", get(service_log))
        .route(
            "/api/v2/assets/{id}/packages/last-change",
            get(last_package_change),
        )
}

async fn service_log(
    State(state): State<ParityApiState>,
    Path((asset_id, name)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let service = service_name(&name)?;
    let doing = format!("read the log of {service}");
    let command = format!("sysop.service.logs:{service}");
    read_from_device(&state, &headers, &asset_id, &doing, &command).await
}

async fn last_package_change(
    State(state): State<ParityApiState>,
    Path(asset_id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    require_bearer(&state.api_tokens, &headers)?;
    let asset = require_stored_asset(&state, &asset_id).await?;
    let last = state.package_changes.last(&asset.asset_id);
    Ok(Json(json!({ "data": last })))
}

/// The latest package change of each device since the Hub started.
#[derive(Clone, Default)]
pub(super) struct PackageChanges {
    by_device: Arc<Mutex<BTreeMap<String, PackageChangeRecord>>>,
}

impl PackageChanges {
    /// Refuses a second change while one runs: a package manager works on one at a time.
    pub(super) fn begin(
        &self,
        asset: &StoredAsset,
        action: &str,
        packages: &[String],
    ) -> Result<(), ApiError> {
        let mut changes = self.lock();
        let running = changes.get(&asset.asset_id);
        if running.is_some_and(PackageChangeRecord::is_running) {
            let name = &asset.name;
            return Err(ApiError::conflict(format!(
                "{name} is still changing packages. Nothing new was started."
            )));
        }
        let change = PackageChangeRecord {
            action: action.to_owned(),
            packages: packages.to_vec(),
            state: "running".to_owned(),
            error: String::new(),
            reboot_required: false,
            started_unix: unix_now(),
            finished_unix: None,
        };
        changes.insert(asset.asset_id.clone(), change);
        Ok(())
    }

    pub(super) fn forget(&self, asset_id: &str) {
        self.lock().remove(asset_id);
    }

    pub(super) fn finish(&self, asset_id: &str, result: &Result<CommandReply, DeviceError>) {
        let mut changes = self.lock();
        let Some(change) = changes.get_mut(asset_id) else {
            return;
        };
        change.finished_unix = Some(unix_now());
        match result {
            Ok(reply) => {
                let answer: Value = serde_json::from_str(&reply.output).unwrap_or_default();
                change.reboot_required = answer["reboot_required"].as_bool().unwrap_or(false);
                change.state = "succeeded".to_owned();
            }
            Err(err) => {
                change.state = "failed".to_owned();
                change.error = err.to_string();
            }
        }
    }

    fn last(&self, asset_id: &str) -> Option<PackageChangeRecord> {
        self.lock().get(asset_id).cloned()
    }

    fn lock(&self) -> MutexGuard<'_, BTreeMap<String, PackageChangeRecord>> {
        self.by_device
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Risk: an update that failed after the app stopped waiting is reported as done, or a
    /// second one starts while the first still runs.
    #[test]
    fn a_failed_update_is_remembered_and_only_one_runs() {
        let changes = PackageChanges::default();
        let asset = StoredAsset {
            asset_id: "nas01".to_owned(),
            name: "nas01".to_owned(),
            ..StoredAsset::default()
        };
        changes.begin(&asset, "update", &[]).unwrap();
        assert!(changes.begin(&asset, "update", &[]).is_err());
        let reason = "nas01 could not update all packages: No space left on device.";
        changes.finish("nas01", &Err(DeviceError::Failed(reason.to_owned())));
        let last = changes.last("nas01").unwrap();
        assert_eq!(
            (last.state.as_str(), last.error.as_str()),
            ("failed", reason)
        );
        assert!(changes.begin(&asset, "update", &[]).is_ok());
    }
}
