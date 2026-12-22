//! Thin UniFFI boundary exposing `labtether-client-core` to the iOS SwiftUI shell.
//!
//! Keeping API transport, auth headers, and decoding in Rust allows the iOS app to stay
//! a thin SwiftUI view layer consuming a single `.xcframework`.

pub mod client_v3;
pub mod models;
pub mod models_extra;
pub mod mutations_v3;
pub mod pq_transport;
mod runtime;

pub use client_v3::{MobileActionRunResult, MobileV3Client};
use labtether_client_core::{AlertSummary, ClientError, HubClient, HubHealth, NodeSummary};
pub use models::{
    MobileAction, MobileAuditEvent, MobileContainer, MobileGroup, MobileHealthCheck,
    MobileLogEntry, MobileSchedule, MobileService, MobileWhoAmI,
};
pub use models_extra::{MobileAlertRule, MobileAlertSilence, MobileTopologyEdge, MobileWebhook};
pub use mutations_v3::{
    MobileCommandResult, MobileConnectedAgent, MobileContainerActionResult, MobilePowerResult,
    MobileRemoteViewTicket, MobileSecurityPosture, MobileV3Ops,
};
pub use pq_transport::{MobileHttpHeader, MobilePqTransport, MobileRawHttpResponse};
use runtime::{parse_spki_pin, shared_runtime};
use thiserror::Error;

uniffi::setup_scaffolding!();

#[derive(Debug, Error, uniffi::Error)]
#[uniffi(flat_error)]
pub enum MobileError {
    #[error("invalid hub url: {0}")]
    InvalidUrl(String),
    #[error("authentication failed")]
    Unauthorized,
    #[error("connection failed: {0}")]
    Network(String),
    #[error("hub error: {0}")]
    Hub(String),
}

impl From<ClientError> for MobileError {
    fn from(value: ClientError) -> Self {
        match value {
            ClientError::InvalidUrl(msg) => Self::InvalidUrl(msg),
            // The iOS app has one answer for a wrong token and for a missing right.
            ClientError::Unauthorized | ClientError::HttpStatus { status: 403, .. } => {
                Self::Unauthorized
            }
            ClientError::Transport(msg) => Self::Network(msg),
            ClientError::HttpStatus { status, message } => {
                Self::Hub(format!("status {status}: {message}"))
            }
            ClientError::ResponseTooLarge => Self::Hub("response too large".to_owned()),
            ClientError::Decode(err) => Self::Hub(err.to_string()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct MobileHealth {
    pub status: String,
    pub version: String,
}

impl From<HubHealth> for MobileHealth {
    fn from(health: HubHealth) -> Self {
        Self {
            status: health.status,
            version: health.version,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct MobileNode {
    pub asset_id: String,
    pub name: String,
    pub status: String,
    pub platform: String,
    pub capabilities: Vec<String>,
    pub last_seen_unix: i64,
}

impl From<NodeSummary> for MobileNode {
    fn from(node: NodeSummary) -> Self {
        Self {
            asset_id: node.asset_id,
            name: node.name,
            status: node.status,
            platform: node.platform,
            capabilities: node.capabilities,
            last_seen_unix: node.last_seen_unix,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct MobileAlert {
    pub asset_id: String,
    pub asset_name: String,
    pub summary: String,
    pub active: bool,
    pub acknowledged: bool,
    pub updated_unix: i64,
}

impl From<AlertSummary> for MobileAlert {
    fn from(alert: AlertSummary) -> Self {
        Self {
            asset_id: alert.asset_id,
            asset_name: alert.asset_name,
            summary: alert.summary,
            active: alert.active,
            acknowledged: alert.acknowledged,
            updated_unix: alert.updated_unix,
        }
    }
}

fn build_hub_client(inner: HubClient) -> Result<MobileHubClient, MobileError> {
    let _ = shared_runtime()?;
    Ok(MobileHubClient { inner })
}

#[derive(uniffi::Object)]
pub struct MobileHubClient {
    inner: HubClient,
}

#[uniffi::export]
impl MobileHubClient {
    #[uniffi::constructor]
    pub fn new(base_url: String, token: Option<String>) -> Result<Self, MobileError> {
        let inner = HubClient::new(&base_url, token)?;
        build_hub_client(inner)
    }

    #[uniffi::constructor]
    pub fn new_with_strict_pq(
        base_url: String,
        token: Option<String>,
        strict_pq: bool,
    ) -> Result<Self, MobileError> {
        let inner = HubClient::new_with_strict_pq(&base_url, token, strict_pq)?;
        build_hub_client(inner)
    }

    #[uniffi::constructor]
    pub fn with_ca_pem(
        base_url: String,
        token: Option<String>,
        ca_pem: Vec<u8>,
        strict_pq: bool,
    ) -> Result<Self, MobileError> {
        let inner = HubClient::with_ca_pem(&base_url, token, &ca_pem, strict_pq)?;
        build_hub_client(inner)
    }

    #[uniffi::constructor]
    pub fn with_spki_pin(
        base_url: String,
        token: Option<String>,
        spki_sha256: Vec<u8>,
        strict_pq: bool,
    ) -> Result<Self, MobileError> {
        let pin = parse_spki_pin(&spki_sha256)?;
        let inner = HubClient::with_spki_pin(&base_url, token, pin, strict_pq)?;
        build_hub_client(inner)
    }

    pub fn health_status(&self) -> Result<MobileHealth, MobileError> {
        let health = shared_runtime()?.block_on(self.inner.health())?;
        Ok(MobileHealth::from(health))
    }

    pub fn list_nodes(&self) -> Result<Vec<MobileNode>, MobileError> {
        let nodes = shared_runtime()?.block_on(self.inner.list_nodes())?;
        Ok(nodes.into_iter().map(MobileNode::from).collect())
    }

    pub fn list_alerts(&self) -> Result<Vec<MobileAlert>, MobileError> {
        let alerts = shared_runtime()?.block_on(self.inner.list_alerts())?;
        Ok(alerts.into_iter().map(MobileAlert::from).collect())
    }

    pub fn ack_alert(&self, asset_id: String) -> Result<bool, MobileError> {
        let resp = shared_runtime()?.block_on(self.inner.ack_alert(&asset_id))?;
        Ok(resp.acknowledged)
    }
}

#[cfg(test)]
mod tests {
    use labtether_client_core::ClientError;

    use super::MobileError;

    /// Risk: losing error distinctions across the FFI boundary prevents the iOS app from
    /// prompting for re-authentication on 401/403 or surfacing network vs Hub failures.
    #[test]
    fn maps_client_errors_to_mobile_error_variants() {
        assert!(matches!(
            MobileError::from(ClientError::InvalidUrl("bad scheme".to_owned())),
            MobileError::InvalidUrl(msg) if msg == "bad scheme"
        ));
        assert!(matches!(
            MobileError::from(ClientError::Unauthorized),
            MobileError::Unauthorized
        ));
        assert!(matches!(
            MobileError::from(ClientError::Transport("connection refused".to_owned())),
            MobileError::Network(msg) if msg == "connection refused"
        ));
        assert!(matches!(
            MobileError::from(ClientError::HttpStatus {
                status: 503,
                message: "unavailable".to_owned(),
            }),
            MobileError::Hub(msg) if msg == "status 503: unavailable"
        ));
        assert!(matches!(
            MobileError::from(ClientError::ResponseTooLarge),
            MobileError::Hub(msg) if msg == "response too large"
        ));
    }
}
