//! Request and response DTOs and input validators for the operations control plane sub-router.

use labtether_hub_core::operations::{
    PowerAction, RolloutStrategy, SettingBounds, SettingRecord, SettingSource, SettingValue,
    UpdateTargetState,
};
use serde::{Deserialize, Serialize};

use crate::routes_realtime::{DEFAULT_COMMAND_TIMEOUT_SECS, MAX_COMMAND_TIMEOUT_SECS};

pub(super) const MAX_REQUEST_BYTES: usize = 64 * 1024;
pub(super) const MAX_REASON_BYTES: usize = 512;
pub(super) const MAX_MAC_BYTES: usize = 64;
pub(super) const MAX_PATH_BYTES: usize = 2_048;
pub(super) const MAX_SUMMARY_BYTES: usize = 512;
pub(super) const MAX_ROLLOUT_TARGETS: usize = 1_000;
pub(super) const MAX_ROLLOUT_SCOPES: usize = 32;

/// JSON error payload returned by operations control plane routes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorBody {
    pub error: String,
}

/// Supported power action inputs accepted by `POST /api/v2/assets/{asset_id}/power`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PowerActionInput {
    Reboot,
    Shutdown,
    WakeOnLan,
}

impl From<PowerActionInput> for PowerAction {
    fn from(value: PowerActionInput) -> Self {
        match value {
            PowerActionInput::Reboot => Self::Reboot,
            PowerActionInput::Shutdown => Self::Shutdown,
            PowerActionInput::WakeOnLan => Self::Wake,
        }
    }
}

/// Request body for `POST /api/v2/assets/{asset_id}/power`.
///
/// `PowerController::evaluate` sets the stored `reason` field from policy evaluation,
/// so the caller's `reason` is accepted and length-checked here.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct PowerActionRequest {
    pub action: PowerActionInput,
    #[serde(default)]
    pub reason: String,
    #[serde(default)]
    pub mac_address: Option<String>,
    #[serde(default)]
    pub force: bool,
}

/// Request body for `POST /api/v2/assets/{asset_id}/files/list`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct FileListRequest {
    pub path: String,
    #[serde(default)]
    pub show_hidden: bool,
    #[serde(default)]
    pub timeout_seconds: Option<u64>,
}

/// Serializable runtime setting returned by `GET /api/v2/settings` and `PATCH /api/v2/settings/{key}`.
///
/// Uses the canonical dot-separated key name accepted by `SettingKey::parse`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SettingEntry {
    pub key: String,
    pub value: SettingValue,
    pub bounds: SettingBounds,
    pub source: SettingSource,
    pub updated_by: String,
    pub updated_unix: i64,
}

impl From<&SettingRecord> for SettingEntry {
    fn from(record: &SettingRecord) -> Self {
        Self {
            key: record.key.as_str().to_owned(),
            value: record.value,
            bounds: record.key.bounds(),
            source: record.source,
            updated_by: record.updated_by.clone(),
            updated_unix: record.updated_unix,
        }
    }
}

/// Request body for `PATCH /api/v2/settings/{key}`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct UpdateSettingRequest {
    pub value: SettingValue,
}

/// Request body for `POST /api/v2/updates/rollouts`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct CreateRolloutRequest {
    pub plan_id: String,
    pub name: String,
    pub strategy: RolloutStrategy,
    pub target_assets: Vec<String>,
    pub batch_size: usize,
    pub failure_threshold: usize,
    #[serde(default)]
    pub scopes: Vec<String>,
    #[serde(default)]
    pub dry_run: bool,
}

/// One target outcome supplied when advancing a rollout plan.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct RolloutTargetOutcome {
    pub asset_id: String,
    pub state: UpdateTargetState,
    #[serde(default)]
    pub summary: String,
}

/// Request body for `POST /api/v2/updates/rollouts/{plan_id}/advance`.
///
/// An empty body or empty `outcomes` list starts pending targets in the next stage.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct AdvanceRolloutRequest {
    #[serde(default)]
    pub outcomes: Vec<RolloutTargetOutcome>,
}

/// Validates a directory path before sending a file-list request to an agent.
pub(super) fn validate_file_list_path(path: &str) -> Result<(), &'static str> {
    if path.is_empty() || path.trim().is_empty() {
        return Err("path must not be empty");
    }
    if path.len() > MAX_PATH_BYTES {
        return Err("path exceeds maximum allowed length");
    }
    if path.contains('\0') {
        return Err("path must not contain NUL bytes");
    }
    if path.chars().any(char::is_control) {
        return Err("path must not contain control characters");
    }
    if path.split(['/', '\\']).any(|segment| segment == "..") {
        return Err("path must not contain '..' traversal components");
    }
    Ok(())
}

/// Validates an optional command timeout in seconds against shared Hub bounds.
pub(super) fn validate_timeout_secs(timeout_seconds: Option<u64>) -> Result<u64, String> {
    match timeout_seconds {
        None => Ok(DEFAULT_COMMAND_TIMEOUT_SECS),
        Some(secs) if (1..=MAX_COMMAND_TIMEOUT_SECS).contains(&secs) => Ok(secs),
        Some(_) => Err(format!(
            "timeout_seconds must be between 1 and {MAX_COMMAND_TIMEOUT_SECS}"
        )),
    }
}
