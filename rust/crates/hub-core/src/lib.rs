//! Core Hub domain logic: token authentication, heartbeat ingestion, and alert lifecycle.

pub mod agent_update_report;
pub mod alerting;
pub mod auth;
pub mod automation;
pub mod device_alerts;
pub mod device_details;
pub mod groups;
pub mod incidents;
pub mod notifications;
pub mod operations;
pub mod secrets;
pub mod telemetry;
mod tokens;

use std::sync::Arc;

use labtether_hub_db::{HubStore, MemoryStore, StoreError, StoredAlert, StoredAsset, unix_now};
use labtether_protocol::{HeartbeatData, canonical_enrollment_asset_id};
use thiserror::Error;
use tokio::sync::{RwLock, RwLockReadGuard, RwLockWriteGuard};

use device_alerts::{AlertSuppression, apply_device_status, status_summary};
use device_details::{DeviceDetailsRegistry, reported_label};
pub use tokens::TokenRegistry;

#[derive(Debug, Error, PartialEq, Eq)]
pub enum HubError {
    #[error("unauthorized token")]
    Unauthorized,
    #[error("missing required asset identifier")]
    InvalidAsset,
    #[error("record not found: {0}")]
    NotFound(String),
    #[error("storage failure: {0}")]
    Storage(String),
}

impl From<StoreError> for HubError {
    fn from(err: StoreError) -> Self {
        match err {
            StoreError::NotFound(subject) => Self::NotFound(subject),
            other => Self::Storage(other.to_string()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeartbeatOutcome {
    pub asset_id: String,
    pub status: String,
    /// The device's alert, when this heartbeat opened, changed or closed it.
    pub alert: Option<StoredAlert>,
}

#[derive(Debug)]
pub struct HubEngine {
    pub api_tokens: Arc<TokenRegistry>,
    pub agent_tokens: Arc<TokenRegistry>,
    store: Arc<dyn HubStore>,
    suppression: AlertSuppression,
    details: DeviceDetailsRegistry,
    /// Read while something is written about devices, and written while one is removed.
    device_list: RwLock<()>,
}

impl Default for HubEngine {
    fn default() -> Self {
        Self::in_memory()
    }
}

impl HubEngine {
    pub fn in_memory() -> Self {
        Self::with_store(Arc::new(MemoryStore::new()))
    }

    pub fn with_store(store: Arc<dyn HubStore>) -> Self {
        Self::with_store_and_tokens(
            store,
            Arc::new(TokenRegistry::default()),
            Arc::new(TokenRegistry::default()),
        )
    }

    pub fn with_store_and_tokens(
        store: Arc<dyn HubStore>,
        api_tokens: Arc<TokenRegistry>,
        agent_tokens: Arc<TokenRegistry>,
    ) -> Self {
        Self {
            api_tokens,
            agent_tokens,
            store,
            suppression: AlertSuppression::default(),
            details: DeviceDetailsRegistry::default(),
            device_list: RwLock::default(),
        }
    }

    /// Makes heartbeats respect silences and maintenance windows.
    pub fn with_suppression(mut self, suppression: AlertSuppression) -> Self {
        self.suppression = suppression;
        self
    }

    pub fn suppression(&self) -> &AlertSuppression {
        &self.suppression
    }

    pub fn details(&self) -> &DeviceDetailsRegistry {
        &self.details
    }

    pub fn store(&self) -> &Arc<dyn HubStore> {
        &self.store
    }

    /// Hold this while you write about devices, so that none is removed in between and then
    /// comes back with what you write. Do not take it twice.
    pub async fn recording(&self) -> RwLockReadGuard<'_, ()> {
        self.device_list.read().await
    }

    /// Hold this while you remove a device. It waits for everything that is being recorded.
    pub async fn removing(&self) -> RwLockWriteGuard<'_, ()> {
        self.device_list.write().await
    }

    pub async fn ingest_heartbeat(
        &self,
        agent_token: &str,
        heartbeat: &HeartbeatData,
    ) -> Result<HeartbeatOutcome, HubError> {
        self.agent_tokens.verify(agent_token)?;
        self.accept_heartbeat(heartbeat).await
    }

    /// Records a heartbeat from a device whose token the caller has checked.
    pub async fn accept_heartbeat(
        &self,
        heartbeat: &HeartbeatData,
    ) -> Result<HeartbeatOutcome, HubError> {
        let asset_id = canonical_enrollment_asset_id(&heartbeat.asset_id);
        if asset_id.is_empty() {
            return Err(HubError::InvalidAsset);
        }
        let name = if heartbeat.name.trim().is_empty() {
            asset_id.clone()
        } else {
            heartbeat.name.trim().to_owned()
        };
        let status = if heartbeat.status.trim().is_empty() {
            "online".to_owned()
        } else {
            heartbeat.status.trim().to_owned()
        };
        let now = unix_now();

        let asset = StoredAsset {
            asset_id: asset_id.clone(),
            name,
            status: status.clone(),
            platform: heartbeat.platform.trim().to_owned(),
            capabilities: heartbeat.capabilities.clone(),
            last_seen_unix: now,
            ..StoredAsset::default()
        };
        let alert = self.record_device(asset, heartbeat).await?;
        Ok(HeartbeatOutcome {
            asset_id,
            status,
            alert,
        })
    }

    /// Stores what an already admitted device reported and updates its alert.
    pub async fn record_device(
        &self,
        mut asset: StoredAsset,
        heartbeat: &HeartbeatData,
    ) -> Result<Option<StoredAlert>, HubError> {
        let now = asset.last_seen_unix;
        asset.device_type = reported_label(&heartbeat.r#type);
        asset.source = reported_label(&heartbeat.source);
        let mac = heartbeat.metadata.get("mac_address");
        asset.mac_address = mac.and_then(|mac| operations::wakeable_mac(mac));
        self.store.upsert_asset(asset.clone()).await?;
        self.details.record(&asset.asset_id, heartbeat, now);
        let suppressed = self.suppression.is_suppressed(&asset.asset_id, now);
        let summary = status_summary(&asset.status);
        Ok(apply_device_status(self.store.as_ref(), &asset, &summary, suppressed, now).await?)
    }

    pub async fn list_assets(&self, api_token: &str) -> Result<Vec<StoredAsset>, HubError> {
        self.api_tokens.verify(api_token)?;
        Ok(self.store.list_assets().await?)
    }

    pub async fn list_alerts(&self, api_token: &str) -> Result<Vec<StoredAlert>, HubError> {
        self.api_tokens.verify(api_token)?;
        Ok(self.store.list_alerts().await?)
    }

    pub async fn acknowledge_alert(
        &self,
        api_token: &str,
        asset_id: &str,
    ) -> Result<StoredAlert, HubError> {
        self.api_tokens.verify(api_token)?;
        let normalized = canonical_enrollment_asset_id(asset_id);
        if normalized.is_empty() {
            return Err(HubError::InvalidAsset);
        }
        // Devices found by a connector have ids such as `docker:docker01`.
        let exact = asset_id.trim();
        let known = self.store.get_alert(exact).await?.is_some();
        let key = if known { exact } else { &normalized };
        Ok(self.store.acknowledge_alert(key).await?)
    }
}

#[cfg(test)]
mod tests {
    use labtether_protocol::HeartbeatData;

    use super::{HubEngine, HubError};

    fn sample_heartbeat(asset_id: &str, status: &str) -> HeartbeatData {
        HeartbeatData {
            asset_id: asset_id.to_owned(),
            r#type: "server".to_owned(),
            name: "nas01".to_owned(),
            source: "agent".to_owned(),
            status: status.to_owned(),
            platform: "linux".to_owned(),
            capabilities: vec!["terminal".to_owned(), "files".to_owned()],
            ..HeartbeatData::default()
        }
    }

    /// Risk: a device cannot be woken, because its MAC address is lost when its agent stops, or
    /// because an address that wakes nothing was kept.
    #[tokio::test]
    async fn the_last_real_mac_address_of_a_device_is_kept() {
        let engine = HubEngine::in_memory();
        for (reported, kept) in [
            (Some("02-00-5E-00-53-01"), Some("02:00:5e:00:53:01")),
            (None, Some("02:00:5e:00:53:01")),
            (Some("00:00:00:00:00:00"), Some("02:00:5e:00:53:01")),
            (Some("ff:ff:ff:ff:ff:ff"), Some("02:00:5e:00:53:01")),
            (Some("02:00:5e:00:53:02"), Some("02:00:5e:00:53:02")),
        ] {
            let mut beat = sample_heartbeat("nas01", "online");
            if let Some(mac) = reported {
                beat.metadata
                    .insert("mac_address".to_owned(), mac.to_owned());
            }
            engine.accept_heartbeat(&beat).await.expect("heartbeat");
            let stored = engine.store().get_asset("nas01").await.expect("read");
            let mac = stored.expect("device").mac_address;
            assert_eq!(mac.as_deref(), kept, "after {reported:?}");
        }
    }

    /// Risk: a revoked or unknown agent token can keep posting heartbeats after revocation.
    #[tokio::test]
    async fn revoked_agent_token_is_rejected_immediately() {
        let engine = HubEngine::in_memory();
        engine.agent_tokens.allow("agent-secret-1");
        engine.api_tokens.allow("api-secret-1");

        let ok = engine
            .ingest_heartbeat("agent-secret-1", &sample_heartbeat("Node-01", ""))
            .await
            .expect("allowed token");
        assert_eq!(ok.asset_id, "node-01");
        assert_eq!(ok.status, "online");

        engine.agent_tokens.revoke("agent-secret-1");
        let err = engine
            .ingest_heartbeat("agent-secret-1", &sample_heartbeat("Node-01", ""))
            .await
            .unwrap_err();
        assert_eq!(err, HubError::Unauthorized);
    }

    /// Risk: unauthorized API callers could list inventory/alerts or acknowledge incidents
    /// without a valid API token.
    #[tokio::test]
    async fn api_methods_require_valid_api_token() {
        let engine = HubEngine::in_memory();
        assert_eq!(
            engine.list_assets("wrong").await.unwrap_err(),
            HubError::Unauthorized
        );
        assert_eq!(
            engine.list_assets("").await.unwrap_err(),
            HubError::Unauthorized
        );
        assert_eq!(
            engine.list_alerts("wrong").await.unwrap_err(),
            HubError::Unauthorized
        );
        assert_eq!(
            engine
                .acknowledge_alert("wrong", "node-01")
                .await
                .unwrap_err(),
            HubError::Unauthorized
        );
    }

    /// Risk: degraded nodes failing to open alerts, repeated heartbeats clearing an existing
    /// acknowledgement, or recovery failing to resolve an incident breaks alert handling.
    #[tokio::test]
    async fn degraded_alert_acknowledge_and_online_recovery_lifecycle() {
        let engine = HubEngine::in_memory();
        engine.agent_tokens.allow("agent-secret-1");
        engine.api_tokens.allow("api-secret-1");

        engine
            .ingest_heartbeat("agent-secret-1", &sample_heartbeat("Node-01", "online"))
            .await
            .expect("online heartbeat");
        assert!(engine.list_alerts("api-secret-1").await.unwrap().is_empty());
        assert_eq!(
            engine
                .acknowledge_alert("api-secret-1", "node-01")
                .await
                .unwrap_err(),
            HubError::NotFound("node-01".to_owned())
        );

        engine
            .ingest_heartbeat("agent-secret-1", &sample_heartbeat("Node-01", "degraded"))
            .await
            .expect("degraded heartbeat");
        let alerts = engine.list_alerts("api-secret-1").await.unwrap();
        assert_eq!(alerts.len(), 1);
        assert_eq!(alerts[0].asset_id, "node-01");
        assert_eq!(alerts[0].asset_name, "nas01");
        assert!(alerts[0].active);
        assert!(!alerts[0].acknowledged);

        let acked = engine
            .acknowledge_alert("api-secret-1", "node-01")
            .await
            .expect("ack alert");
        assert!(acked.active);
        assert!(acked.acknowledged);

        // Subsequent degraded heartbeats must preserve an active acknowledgement.
        engine
            .ingest_heartbeat("agent-secret-1", &sample_heartbeat("Node-01", "degraded"))
            .await
            .expect("repeated degraded heartbeat");
        let after_repeat = engine.list_alerts("api-secret-1").await.unwrap();
        assert!(after_repeat[0].active);
        assert!(after_repeat[0].acknowledged);

        // Returning to online resolves the active alert cleanly.
        engine
            .ingest_heartbeat("agent-secret-1", &sample_heartbeat("Node-01", "online"))
            .await
            .expect("recovery heartbeat");
        let resolved = engine.list_alerts("api-secret-1").await.unwrap();
        assert_eq!(resolved.len(), 1);
        assert!(!resolved[0].active);

        // A new fault after recovery opens a fresh unacknowledged alert.
        engine
            .ingest_heartbeat("agent-secret-1", &sample_heartbeat("Node-01", "error"))
            .await
            .expect("reopened error heartbeat");
        let reopened = engine.list_alerts("api-secret-1").await.unwrap();
        assert!(reopened[0].active);
        assert!(!reopened[0].acknowledged);
    }
}
