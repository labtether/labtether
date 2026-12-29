//! Proxmox VE, Portainer, TrueNAS and Proxmox Backup Server, as the Hub reaches them: the
//! connections, the storage behind them, and starting and stopping their guests.

use std::fmt;

use http::Method;
use serde::{Deserialize, Serialize};

use crate::endpoints::validate_path_segment;
use crate::{ClientError, HubClient};

const PATH: &str = "api/v2/connections";

/// What the Hub connects to.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ConnectionKind {
    #[default]
    Proxmox,
    Portainer,
    Truenas,
    Pbs,
    Unraid,
}

impl ConnectionKind {
    pub const ALL: [Self; 5] = [
        Self::Proxmox,
        Self::Portainer,
        Self::Truenas,
        Self::Pbs,
        Self::Unraid,
    ];

    /// The word in the API, in the database and at the start of device IDs.
    pub const fn slug(self) -> &'static str {
        match self {
            Self::Proxmox => "proxmox",
            Self::Portainer => "portainer",
            Self::Truenas => "truenas",
            Self::Pbs => "pbs",
            Self::Unraid => "unraid",
        }
    }

    pub fn parse(slug: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.slug() == slug)
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Proxmox => "Proxmox VE",
            Self::Portainer => "Portainer",
            Self::Truenas => "TrueNAS",
            Self::Pbs => "Proxmox Backup Server",
            Self::Unraid => "Unraid",
        }
    }

    /// The port that the product listens on after its installation.
    pub const fn port(self) -> u16 {
        match self {
            Self::Proxmox => 8006,
            Self::Portainer => 9443,
            Self::Truenas | Self::Unraid => 443,
            Self::Pbs => 8007,
        }
    }

    /// Whether the secret belongs to a token with an ID, such as `labtether@pve!hub`.
    pub const fn has_token_id(self) -> bool {
        matches!(self, Self::Proxmox | Self::Pbs)
    }
}

/// A connection from `GET /api/v2/connections`. The secret is never in it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ConnectionRecord {
    pub id: String,
    pub kind: ConnectionKind,
    pub name: String,
    /// For example `https://pve01.example.test:8006`.
    pub address: String,
    /// Empty for a kind that has only a key.
    pub token_id: String,
    /// The CA that signed the server's certificate.
    pub ca_cert_pem: Option<String>,
    /// SHA-256 of the only certificate that is accepted.
    pub fingerprint: Option<String>,
    pub created_by: String,
    pub created_unix: i64,
    /// Whether it answered the last time. `None` when it was not asked yet.
    pub reachable: Option<bool>,
    pub error: Option<String>,
    pub checked_unix: Option<i64>,
    /// What it answered last, such as "Proxmox VE 9.1.4, 2 nodes, 6 guests".
    pub found: Option<String>,
    /// Stands for what a person can change. A change must name it.
    pub version: String,
}

/// A new connection, or a change of one, which names only what is different.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ConnectionDraft {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// Only for a new connection.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<ConnectionKind>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub token_id: Option<String>,
    /// The token secret or the API key. The saved one stays when this is missing.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub secret: Option<String>,
    /// Empty to trust the known authorities instead of an own CA.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ca_cert_pem: Option<String>,
    /// Empty to trust no single certificate any more.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fingerprint: Option<String>,
}

impl ConnectionDraft {
    /// Whether the Hub has to reach the server in another way after this change.
    pub const fn changes_access(&self) -> bool {
        self.address.is_some()
            || self.token_id.is_some()
            || self.secret.is_some()
            || self.ca_cert_pem.is_some()
            || self.fingerprint.is_some()
    }
}

impl fmt::Debug for ConnectionDraft {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ConnectionDraft")
            .field("kind", &self.kind)
            .field("name", &self.name)
            .field("address", &self.address)
            .field("secret", &self.secret.as_ref().map(|_| "[REDACTED]"))
            .finish_non_exhaustive()
    }
}

/// What a test of a connection found.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ConnectionTest {
    pub ok: bool,
    /// Such as "Proxmox VE 9.1.4, 2 nodes, 6 guests".
    pub found: Option<String>,
    pub error: Option<String>,
    /// The field of the draft that the error is about.
    pub field: Option<String>,
    /// SHA-256 of the certificate that the server showed, when it is not trusted.
    pub fingerprint: Option<String>,
}

/// A pool or a datastore from `GET /api/v2/storage`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct StorageVolume {
    /// The device it belongs to.
    pub asset_id: String,
    pub name: String,
    /// What it is in the words of its product, such as "ZFS pool" or "Datastore".
    pub kind: String,
    /// The product's word when something is wrong with it, such as "DEGRADED".
    pub problem: Option<String>,
    pub used_bytes: Option<u64>,
    pub total_bytes: Option<u64>,
    pub checked_unix: i64,
}

/// What the Hub can do with a guest of a hypervisor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GuestAction {
    Start,
    /// Asks the system of the guest to shut down and to start again.
    Restart,
    /// Asks the system of the guest to shut down.
    ShutDown,
    /// Like pulling the plug.
    Stop,
}

impl GuestAction {
    pub const ALL: [Self; 4] = [Self::Start, Self::Restart, Self::ShutDown, Self::Stop];

    pub const fn slug(self) -> &'static str {
        match self {
            Self::Start => "start",
            Self::Restart => "restart",
            Self::ShutDown => "shutdown",
            Self::Stop => "stop",
        }
    }

    pub fn parse(slug: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|action| action.slug() == slug)
    }
}

impl HubClient {
    /// Tries a connection without saving it. With `id`, what the draft leaves out is taken from
    /// the saved connection.
    pub async fn test_connection(
        &self,
        id: Option<&str>,
        draft: &ConnectionDraft,
    ) -> Result<ConnectionTest, ClientError> {
        let path = match id {
            Some(id) => format!(
                "{PATH}/{}/test",
                validate_path_segment(id, "connection id")?
            ),
            None => format!("{PATH}/test"),
        };
        self.send_json(Method::POST, &path, Some(draft)).await
    }

    pub async fn remove_connection(&self, id: &str) -> Result<(), ClientError> {
        self.remove("connections", id).await
    }

    /// Returns once the hypervisor has done it.
    pub async fn guest_action(
        &self,
        asset_id: &str,
        action: GuestAction,
    ) -> Result<(), ClientError> {
        let id = validate_path_segment(asset_id, "asset id")?;
        let path = format!("api/v2/guests/{id}/{}", action.slug());
        self.send_json(Method::POST, &path, Option::<&()>::None)
            .await
    }
}
