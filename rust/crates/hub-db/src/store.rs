//! Storage models, async `HubStore` trait, and thread-safe `MemoryStore`.

use std::collections::BTreeMap;
use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::RwLock;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::backup::HubSnapshot;

/// Boxed future returned by object-safe [`HubStore`] methods.
pub type StoreFuture<'a, T> = Pin<Box<dyn Future<Output = Result<T, StoreError>> + Send + 'a>>;

#[derive(Debug, Error)]
pub enum StoreError {
    #[error("record not found: {0}")]
    NotFound(String),
    #[error("invalid database configuration: {0}")]
    InvalidConfig(String),
    #[error("invalid snapshot: {0}")]
    InvalidSnapshot(String),
    #[error("store lock poisoned")]
    LockPoisoned,
    #[error("serialization failed: {0}")]
    Serialization(#[from] serde_json::Error),
    #[error("database migration failed: {0}")]
    Migration(#[from] sqlx::migrate::MigrateError),
    #[error("database query failed: {0}")]
    Database(#[from] sqlx::Error),
}

/// `last_seen_unix` of a device that was never online.
pub const NEVER_SEEN: i64 = 0;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredAsset {
    pub asset_id: String,
    pub name: String,
    pub status: String,
    pub platform: String,
    pub capabilities: Vec<String>,
    /// When the device was last online, or [`NEVER_SEEN`].
    pub last_seen_unix: i64,
    /// What the device is, for example `host`. `None` until something reports it.
    #[serde(default, rename = "type", skip_serializing_if = "Option::is_none")]
    pub device_type: Option<String>,
    /// What reports it: `agent`, or a connector such as `docker`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    /// The MAC address its agent reported last, such as `aa:bb:cc:dd:ee:ff`. A write without
    /// one keeps the known one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mac_address: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredAlert {
    pub asset_id: String,
    #[serde(default)]
    pub asset_name: String,
    pub summary: String,
    pub active: bool,
    pub acknowledged: bool,
    pub updated_unix: i64,
    /// When the alert opened. `None` for an alert stored by an older Hub.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_unix: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acknowledged_unix: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_unix: Option<i64>,
}

/// Returns current Unix time in whole seconds.
pub fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Object-safe async persistence boundary shared by in-memory and Postgres Hub backends.
pub trait HubStore: Send + Sync + fmt::Debug {
    fn upsert_asset(&self, asset: StoredAsset) -> StoreFuture<'_, ()>;
    /// Forgets a device and its alert. A device that does not exist is not an error.
    fn remove_asset<'a>(&'a self, asset_id: &'a str) -> StoreFuture<'a, ()>;
    fn get_asset<'a>(&'a self, asset_id: &'a str) -> StoreFuture<'a, Option<StoredAsset>>;
    fn list_assets(&self) -> StoreFuture<'_, Vec<StoredAsset>>;
    fn upsert_alert(&self, alert: StoredAlert) -> StoreFuture<'_, ()>;
    fn get_alert<'a>(&'a self, asset_id: &'a str) -> StoreFuture<'a, Option<StoredAlert>>;
    fn list_alerts(&self) -> StoreFuture<'_, Vec<StoredAlert>>;
    fn acknowledge_alert<'a>(&'a self, asset_id: &'a str) -> StoreFuture<'a, StoredAlert>;
    fn export_snapshot(&self) -> StoreFuture<'_, HubSnapshot>;
    fn restore_snapshot(&self, snapshot: HubSnapshot) -> StoreFuture<'_, ()>;
}

#[derive(Debug, Default)]
struct MemoryState {
    assets: BTreeMap<String, StoredAsset>,
    alerts: BTreeMap<String, StoredAlert>,
}

/// Thread-safe in-memory [`HubStore`] for local runs and integration tests.
#[derive(Debug, Default)]
pub struct MemoryStore {
    state: RwLock<MemoryState>,
}

impl MemoryStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn clear(&self) -> Result<(), StoreError> {
        let mut guard = self.state.write().map_err(|_| StoreError::LockPoisoned)?;
        guard.alerts.clear();
        guard.assets.clear();
        Ok(())
    }
}

impl HubStore for MemoryStore {
    fn upsert_asset(&self, mut asset: StoredAsset) -> StoreFuture<'_, ()> {
        Box::pin(async move {
            let mut guard = self.state.write().map_err(|_| StoreError::LockPoisoned)?;
            let state = &mut *guard;
            if let Some(alert) = state.alerts.get_mut(&asset.asset_id) {
                alert.asset_name.clone_from(&asset.name);
            }
            if asset.mac_address.is_none()
                && let Some(known) = state.assets.get(&asset.asset_id)
            {
                asset.mac_address.clone_from(&known.mac_address);
            }
            state.assets.insert(asset.asset_id.clone(), asset);
            Ok(())
        })
    }

    fn remove_asset<'a>(&'a self, asset_id: &'a str) -> StoreFuture<'a, ()> {
        Box::pin(async move {
            let mut guard = self.state.write().map_err(|_| StoreError::LockPoisoned)?;
            guard.assets.remove(asset_id);
            guard.alerts.remove(asset_id);
            Ok(())
        })
    }

    fn get_asset<'a>(&'a self, asset_id: &'a str) -> StoreFuture<'a, Option<StoredAsset>> {
        let asset_id = asset_id.to_owned();
        Box::pin(async move {
            let guard = self.state.read().map_err(|_| StoreError::LockPoisoned)?;
            Ok(guard.assets.get(&asset_id).cloned())
        })
    }

    fn list_assets(&self) -> StoreFuture<'_, Vec<StoredAsset>> {
        Box::pin(async move {
            let guard = self.state.read().map_err(|_| StoreError::LockPoisoned)?;
            Ok(guard.assets.values().cloned().collect())
        })
    }

    fn upsert_alert(&self, mut alert: StoredAlert) -> StoreFuture<'_, ()> {
        Box::pin(async move {
            let mut guard = self.state.write().map_err(|_| StoreError::LockPoisoned)?;
            let state = &mut *guard;
            let Some(asset) = state.assets.get(&alert.asset_id) else {
                return Err(StoreError::NotFound(alert.asset_id));
            };
            alert.asset_name.clone_from(&asset.name);
            state.alerts.insert(alert.asset_id.clone(), alert);
            Ok(())
        })
    }

    fn get_alert<'a>(&'a self, asset_id: &'a str) -> StoreFuture<'a, Option<StoredAlert>> {
        let asset_id = asset_id.to_owned();
        Box::pin(async move {
            let guard = self.state.read().map_err(|_| StoreError::LockPoisoned)?;
            let alert = guard.alerts.get(&asset_id).cloned().map(|mut item| {
                if let Some(asset) = guard.assets.get(&item.asset_id) {
                    item.asset_name.clone_from(&asset.name);
                }
                item
            });
            Ok(alert)
        })
    }

    fn list_alerts(&self) -> StoreFuture<'_, Vec<StoredAlert>> {
        Box::pin(async move {
            let guard = self.state.read().map_err(|_| StoreError::LockPoisoned)?;
            let alerts = guard
                .alerts
                .values()
                .cloned()
                .map(|mut item| {
                    if let Some(asset) = guard.assets.get(&item.asset_id) {
                        item.asset_name.clone_from(&asset.name);
                    }
                    item
                })
                .collect();
            Ok(alerts)
        })
    }

    fn acknowledge_alert<'a>(&'a self, asset_id: &'a str) -> StoreFuture<'a, StoredAlert> {
        let asset_id = asset_id.to_owned();
        Box::pin(async move {
            let mut guard = self.state.write().map_err(|_| StoreError::LockPoisoned)?;
            let state = &mut *guard;
            let Some(alert) = state.alerts.get_mut(&asset_id) else {
                return Err(StoreError::NotFound(asset_id));
            };
            let now = unix_now();
            alert.acknowledged = true;
            alert.updated_unix = now;
            alert.acknowledged_unix.get_or_insert(now);
            if let Some(asset) = state.assets.get(&alert.asset_id) {
                alert.asset_name.clone_from(&asset.name);
            }
            Ok(alert.clone())
        })
    }

    fn export_snapshot(&self) -> StoreFuture<'_, HubSnapshot> {
        Box::pin(async move {
            let guard = self.state.read().map_err(|_| StoreError::LockPoisoned)?;
            let assets = guard.assets.values().cloned().collect();
            let alerts = guard
                .alerts
                .values()
                .cloned()
                .map(|mut item| {
                    if let Some(asset) = guard.assets.get(&item.asset_id) {
                        item.asset_name.clone_from(&asset.name);
                    }
                    item
                })
                .collect();
            Ok(HubSnapshot::new(assets, alerts))
        })
    }

    fn restore_snapshot(&self, snapshot: HubSnapshot) -> StoreFuture<'_, ()> {
        Box::pin(async move {
            snapshot.validate()?;
            let mut next_assets = BTreeMap::new();
            for asset in snapshot.assets {
                next_assets.insert(asset.asset_id.clone(), asset);
            }
            let mut next_alerts = BTreeMap::new();
            for mut alert in snapshot.alerts {
                if let Some(asset) = next_assets.get(&alert.asset_id) {
                    alert.asset_name.clone_from(&asset.name);
                }
                next_alerts.insert(alert.asset_id.clone(), alert);
            }
            let mut guard = self.state.write().map_err(|_| StoreError::LockPoisoned)?;
            guard.assets = next_assets;
            guard.alerts = next_alerts;
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use crate::backup::HubSnapshot;

    use super::{HubStore, MemoryStore, StoreError, StoredAlert, StoredAsset};

    fn sample_asset(asset_id: &str, name: &str, status: &str) -> StoredAsset {
        StoredAsset {
            asset_id: asset_id.to_owned(),
            name: name.to_owned(),
            status: status.to_owned(),
            platform: "linux".to_owned(),
            capabilities: vec!["terminal".to_owned(), "files".to_owned()],
            last_seen_unix: 1_700_000_000,
            ..StoredAsset::default()
        }
    }

    /// Risk: a backup snapshot that drops fields or fails to restore after a wipe breaks
    /// Hub disaster recovery.
    #[tokio::test]
    async fn memory_store_backup_wipe_and_restore_round_trip() {
        let store = MemoryStore::new();
        let nas = sample_asset("node-01", "nas01", "degraded");
        let pve = sample_asset("node-02", "pve01", "online");
        store.upsert_asset(nas.clone()).await.expect("upsert nas");
        store.upsert_asset(pve.clone()).await.expect("upsert pve");
        assert_eq!(store.get_asset("node-01").await.unwrap(), Some(nas.clone()));
        assert_eq!(store.get_asset("missing").await.unwrap(), None);
        store
            .upsert_alert(StoredAlert {
                asset_id: "node-01".to_owned(),
                asset_name: "nas01".to_owned(),
                summary: "nas01 reported status degraded".to_owned(),
                active: true,
                acknowledged: false,
                updated_unix: 1_700_000_010,
                ..StoredAlert::default()
            })
            .await
            .expect("upsert alert");
        let acked = store.acknowledge_alert("node-01").await.expect("ack alert");
        assert!(acked.acknowledged);

        let exported = store.export_snapshot().await.expect("export snapshot");
        let raw_json = exported.to_json_vec().expect("encode json");

        store.clear().expect("wipe store");
        assert!(store.list_assets().await.unwrap().is_empty());
        assert!(store.list_alerts().await.unwrap().is_empty());

        let decoded = HubSnapshot::from_json_slice(&raw_json).expect("decode json");
        store
            .restore_snapshot(decoded)
            .await
            .expect("restore snapshot");

        assert_eq!(store.list_assets().await.unwrap(), vec![nas, pve]);
        assert_eq!(store.list_alerts().await.unwrap(), vec![acked]);
    }

    /// Risk: applying a corrupt or dangling snapshot could wipe live Hub data before failing.
    #[tokio::test]
    async fn restore_snapshot_rejects_invalid_snapshot_without_wiping_live_state() {
        let store = MemoryStore::new();
        let nas = sample_asset("node-01", "nas01", "online");
        store.upsert_asset(nas.clone()).await.expect("upsert nas");

        let dangling = HubSnapshot::new(
            Vec::new(),
            vec![StoredAlert {
                asset_id: "missing-node".to_owned(),
                asset_name: "ghost".to_owned(),
                summary: "ghost reported status offline".to_owned(),
                active: true,
                acknowledged: false,
                updated_unix: 1_700_000_020,
                ..StoredAlert::default()
            }],
        );
        assert!(matches!(
            store.restore_snapshot(dangling).await,
            Err(StoreError::InvalidSnapshot(_))
        ));
        assert_eq!(store.list_assets().await.unwrap(), vec![nas]);
    }
}
