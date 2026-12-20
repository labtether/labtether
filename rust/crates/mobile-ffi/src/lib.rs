//! Thin FFI boundary exposing `labtether-client-core` to the iOS SwiftUI shell.
//!
//! Keeping API transport, auth headers, and decoding in Rust allows the iOS app to stay
//! a thin SwiftUI view layer consuming a single `.xcframework`.

use labtether_client_core::{ClientError, HubClient, HubHealth, NodeSummary};
use thiserror::Error;
use tokio::runtime::{Builder, Runtime};

#[derive(Debug, Error)]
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
            ClientError::Unauthorized => Self::Unauthorized,
            ClientError::Transport(msg) => Self::Network(msg),
            ClientError::HttpStatus { status, message } => {
                Self::Hub(format!("status {status}: {message}"))
            }
            ClientError::ResponseTooLarge => Self::Hub("response too large".to_owned()),
            ClientError::Decode(err) => Self::Hub(err.to_string()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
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

pub struct MobileHubClient {
    runtime: Runtime,
    inner: HubClient,
}

impl MobileHubClient {
    pub fn new(base_url: String, token: Option<String>) -> Result<Self, MobileError> {
        let runtime = Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| MobileError::Network(e.to_string()))?;
        let inner = HubClient::new(&base_url, token)?;
        Ok(Self { runtime, inner })
    }

    pub fn health_status(&self) -> Result<HubHealth, MobileError> {
        Ok(self.runtime.block_on(self.inner.health())?)
    }

    pub fn list_nodes(&self) -> Result<Vec<MobileNode>, MobileError> {
        let nodes = self.runtime.block_on(self.inner.list_nodes())?;
        Ok(nodes.into_iter().map(MobileNode::from).collect())
    }
}
