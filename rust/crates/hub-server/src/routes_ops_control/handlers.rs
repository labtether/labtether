//! Handlers for runtime settings.

use axum::Json;
use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::HeaderMap;
use labtether_hub_core::operations::{SettingKey, SettingSource, SettingValue};
use labtether_hub_db::unix_now;

use crate::access;
use crate::data_key::DataKey;

use super::models::{MAX_REQUEST_BYTES, SettingEntry, UpdateSettingRequest};
use super::{
    ApiError, OpsControlState, map_operations_error, read_json_body, read_lock, require_bearer,
    write_lock,
};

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
