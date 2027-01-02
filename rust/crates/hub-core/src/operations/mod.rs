//! Operations domain: Wake-on-LAN, power guardrails, update rollouts,
//! service catalog, and bounded runtime settings.

mod device_gone;
mod power;
mod services;
mod settings;
mod updates;

use labtether_protocol::canonical_enrollment_asset_id;
use thiserror::Error;

pub use power::{
    POWER_CAPABILITY, PowerAction, PowerController, PowerRequest, PowerRequestStatus, PowerTarget,
    WOL_MAGIC_PACKET_LEN, build_magic_packet, format_mac_address, parse_mac_address, wakeable_mac,
};
pub use services::{
    ServiceCatalog, ServiceEntry, ServiceFilter, ServiceHealth, ServiceHealthSummary,
};
pub use settings::{
    RuntimeSettingsSnapshot, RuntimeSettingsStore, SettingBounds, SettingKey, SettingRecord,
    SettingSource, SettingValue, validate_setting,
};
pub use updates::{
    CreateUpdatePlanRequest, RolloutStrategy, UpdatePlan, UpdatePlanStatus, UpdatePlanner,
    UpdateTarget, UpdateTargetCounts, UpdateTargetState,
};

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum OperationsError {
    #[error("invalid MAC address: {0}")]
    InvalidMac(String),
    #[error("invalid input: {0}")]
    InvalidInput(String),
    #[error("missing required asset identifier")]
    InvalidAsset,
    #[error("record not found: {0}")]
    NotFound(String),
    #[error("record already exists: {0}")]
    Conflict(String),
    #[error("invalid state transition from {from} to {to}")]
    InvalidTransition { from: String, to: String },
    #[error("setting '{key}' failed validation: {reason}")]
    SettingValidation { key: String, reason: String },
}

pub(crate) fn normalize_asset_id(raw: &str) -> Result<String, OperationsError> {
    let normalized = canonical_enrollment_asset_id(raw);
    if normalized.is_empty() {
        return Err(OperationsError::InvalidAsset);
    }
    Ok(normalized)
}

pub(crate) fn normalize_non_empty(field: &str, raw: &str) -> Result<String, OperationsError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(OperationsError::InvalidInput(format!(
            "{field} must not be empty"
        )));
    }
    Ok(trimmed.to_owned())
}
