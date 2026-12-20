//! Core Hub domain logic: token authentication, heartbeat ingestion, and inventory state.

use std::collections::BTreeSet;
use std::time::{SystemTime, UNIX_EPOCH};

use labtether_hub_db::{MemoryAssetStore, StoredAsset};
use labtether_protocol::{HeartbeatData, canonical_enrollment_asset_id};
use sha2::{Digest, Sha256};
use thiserror::Error;

#[derive(Debug, Error, PartialEq, Eq)]
pub enum HubError {
    #[error("unauthorized token")]
    Unauthorized,
    #[error("missing required asset identifier")]
    InvalidAsset,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeartbeatOutcome {
    pub asset_id: String,
    pub status: String,
}

/// Constant-time SHA-256 token registry supporting immediate revocation.
#[derive(Debug, Default)]
pub struct TokenRegistry {
    active_hashes: BTreeSet<[u8; 32]>,
    revoked_hashes: BTreeSet<[u8; 32]>,
}

impl TokenRegistry {
    pub fn allow(&mut self, token: &str) {
        let digest = hash_token(token);
        self.revoked_hashes.remove(&digest);
        self.active_hashes.insert(digest);
    }

    pub fn revoke(&mut self, token: &str) {
        let digest = hash_token(token);
        self.active_hashes.remove(&digest);
        self.revoked_hashes.insert(digest);
    }

    pub fn verify(&self, token: &str) -> Result<(), HubError> {
        if token.is_empty() {
            return Err(HubError::Unauthorized);
        }
        let candidate = hash_token(token);
        if self.revoked_hashes.contains(&candidate) {
            return Err(HubError::Unauthorized);
        }
        let mut matched = 0_u8;
        for stored in &self.active_hashes {
            matched |= constant_time_eq(stored, &candidate);
        }
        if matched == 1 {
            Ok(())
        } else {
            Err(HubError::Unauthorized)
        }
    }
}

#[derive(Debug, Default)]
pub struct HubEngine {
    pub api_tokens: TokenRegistry,
    pub agent_tokens: TokenRegistry,
    store: MemoryAssetStore,
}

impl HubEngine {
    pub fn ingest_heartbeat(
        &mut self,
        agent_token: &str,
        heartbeat: &HeartbeatData,
    ) -> Result<HeartbeatOutcome, HubError> {
        self.agent_tokens.verify(agent_token)?;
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
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);

        self.store.upsert(StoredAsset {
            asset_id: asset_id.clone(),
            name,
            status: status.clone(),
            platform: heartbeat.platform.trim().to_owned(),
            capabilities: heartbeat.capabilities.clone(),
            last_seen_unix: now,
        });

        Ok(HeartbeatOutcome { asset_id, status })
    }

    pub fn list_assets(&self, api_token: &str) -> Result<Vec<StoredAsset>, HubError> {
        self.api_tokens.verify(api_token)?;
        Ok(self.store.list())
    }
}

fn hash_token(token: &str) -> [u8; 32] {
    let digest = Sha256::digest(token.as_bytes());
    let mut out = [0_u8; 32];
    out.copy_from_slice(&digest);
    out
}

fn constant_time_eq(a: &[u8; 32], b: &[u8; 32]) -> u8 {
    let mut diff = 0_u8;
    for i in 0..32 {
        diff |= a[i] ^ b[i];
    }
    u8::from(diff == 0)
}

#[cfg(test)]
mod tests {
    use labtether_protocol::HeartbeatData;

    use super::{HubEngine, HubError};

    fn sample_heartbeat(asset_id: &str) -> HeartbeatData {
        HeartbeatData {
            asset_id: asset_id.to_owned(),
            r#type: "server".to_owned(),
            name: "nas01".to_owned(),
            source: "agent".to_owned(),
            platform: "linux".to_owned(),
            capabilities: vec!["terminal".to_owned(), "files".to_owned()],
            ..HeartbeatData::default()
        }
    }

    /// Risk: a revoked or unknown agent token can keep posting heartbeats after revocation.
    #[test]
    fn revoked_agent_token_is_rejected_immediately() {
        let mut engine = HubEngine::default();
        engine.agent_tokens.allow("agent-secret-1");
        engine.api_tokens.allow("api-secret-1");

        let ok = engine
            .ingest_heartbeat("agent-secret-1", &sample_heartbeat("Node-01"))
            .expect("allowed token");
        assert_eq!(ok.asset_id, "node-01");
        assert_eq!(ok.status, "online");

        engine.agent_tokens.revoke("agent-secret-1");
        let err = engine
            .ingest_heartbeat("agent-secret-1", &sample_heartbeat("Node-01"))
            .unwrap_err();
        assert_eq!(err, HubError::Unauthorized);
    }

    /// Risk: unauthorized API callers could enumerate homelab inventory without a valid token.
    #[test]
    fn list_assets_requires_valid_api_token() {
        let engine = HubEngine::default();
        assert_eq!(
            engine.list_assets("wrong").unwrap_err(),
            HubError::Unauthorized
        );
        assert_eq!(engine.list_assets("").unwrap_err(), HubError::Unauthorized);
    }
}
