//! Serializable JSON backup snapshots and restore validation for Hub storage.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::store::{StoreError, StoredAlert, StoredAsset, unix_now};

/// Current JSON snapshot schema version.
pub const SNAPSHOT_FORMAT_VERSION: u32 = 1;

/// Point-in-time JSON backup snapshot of Hub assets and alert incidents.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HubSnapshot {
    pub format_version: u32,
    pub exported_unix: i64,
    pub assets: Vec<StoredAsset>,
    pub alerts: Vec<StoredAlert>,
}

impl HubSnapshot {
    pub fn new(assets: Vec<StoredAsset>, alerts: Vec<StoredAlert>) -> Self {
        Self {
            format_version: SNAPSHOT_FORMAT_VERSION,
            exported_unix: unix_now(),
            assets,
            alerts,
        }
    }

    pub fn validate(&self) -> Result<(), StoreError> {
        if self.format_version != SNAPSHOT_FORMAT_VERSION {
            return Err(StoreError::InvalidSnapshot(format!(
                "unsupported snapshot version {}",
                self.format_version
            )));
        }
        let mut seen_assets = BTreeSet::new();
        for asset in &self.assets {
            if asset.asset_id.trim().is_empty() {
                return Err(StoreError::InvalidSnapshot(
                    "snapshot contains an asset with an empty asset_id".to_owned(),
                ));
            }
            if !seen_assets.insert(asset.asset_id.as_str()) {
                return Err(StoreError::InvalidSnapshot(format!(
                    "duplicate asset_id '{}'",
                    asset.asset_id
                )));
            }
        }
        let mut seen_alerts = BTreeSet::new();
        for alert in &self.alerts {
            if !seen_assets.contains(alert.asset_id.as_str()) {
                return Err(StoreError::InvalidSnapshot(format!(
                    "alert references missing asset '{}'",
                    alert.asset_id
                )));
            }
            if !seen_alerts.insert(alert.asset_id.as_str()) {
                return Err(StoreError::InvalidSnapshot(format!(
                    "duplicate alert for asset '{}'",
                    alert.asset_id
                )));
            }
        }
        Ok(())
    }

    pub fn to_json_vec(&self) -> Result<Vec<u8>, StoreError> {
        Ok(serde_json::to_vec_pretty(self)?)
    }

    pub fn from_json_slice(bytes: &[u8]) -> Result<Self, StoreError> {
        let snapshot: Self = serde_json::from_slice(bytes)?;
        snapshot.validate()?;
        Ok(snapshot)
    }
}
