//! Handlers for agent file listing and runtime settings.

use std::time::Duration;

use axum::Json;
use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::HeaderMap;
use labtether_hub_core::operations::{SettingKey, SettingSource, SettingValue};
use labtether_hub_db::unix_now;
use labtether_protocol::FileListData;

use crate::access;
use crate::data_key::DataKey;
use crate::ws_broker::CommandReply;

use super::models::{
    FileListRequest, MAX_REQUEST_BYTES, SettingEntry, UpdateSettingRequest,
    validate_file_list_path, validate_timeout_secs,
};
use super::{
    ApiError, OpsControlState, map_operations_error, read_json_body, read_lock, require_asset_id,
    require_bearer, write_lock,
};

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
    let reply = state
        .devices
        .run_within(
            &canonical_asset,
            "list this folder",
            &format!("files.list:{payload}"),
            Duration::from_secs(timeout_secs),
        )
        .await?;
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
    let records = SettingValue::Boolean(true);
    if setting_key == SettingKey::RecordSessions && req.value == records {
        may_record(&state)?;
    }
    let now = unix_now();
    let entry = {
        let mut settings = write_lock(&state.settings);
        let record = settings
            .set(
                setting_key,
                req.value,
                SettingSource::Ui,
                &access::actor(),
                now,
            )
            .map_err(map_operations_error)?;
        SettingEntry::from(record)
    };
    let detail = match entry.value {
        SettingValue::Integer(number) => number.to_string(),
        SettingValue::Boolean(true) => "on".to_owned(),
        SettingValue::Boolean(false) => "off".to_owned(),
    };
    if let Some(pg) = &state.pg {
        super::pg_sync::persist_setting(pg, &entry).await?;
    }
    state
        .audit
        .record("setting.update", &entry.key, "succeeded", &detail)
        .await;
    Ok(Json(entry))
}

/// Recordings are always encrypted, so an admin must not think that a Hub without a key records.
fn may_record(state: &OpsControlState) -> Result<(), ApiError> {
    let reason = match state.key.get() {
        DataKey::Ready(_) if state.pg.is_some() => return Ok(()),
        DataKey::Ready(_) => "This Hub has no database, so it cannot keep recordings.",
        DataKey::Missing => {
            "This Hub has no encryption key, so it cannot keep recordings. Set LABTETHER_ENCRYPTION_KEY and restart the Hub."
        }
        DataKey::Invalid => {
            "The Hub's encryption key is not 32 bytes in base64. Correct it and restart the Hub."
        }
    };
    Err(ApiError::conflict(reason))
}
