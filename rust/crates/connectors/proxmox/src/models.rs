//! Typed request and response models for Proxmox VE API endpoints.

use std::fmt;

use serde::{Deserialize, Deserializer, Serialize};

/// Proxmox guest virtualization kind used in API paths.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GuestKind {
    Qemu,
    Lxc,
}

impl GuestKind {
    /// Returns the Proxmox API path segment (`"qemu"` or `"lxc"`).
    pub const fn as_path_segment(self) -> &'static str {
        match self {
            Self::Qemu => "qemu",
            Self::Lxc => "lxc",
        }
    }
}

impl fmt::Display for GuestKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_path_segment())
    }
}

/// Guest power transition supported by `/nodes/{node}/{kind}/{vmid}/status/{action}`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PowerAction {
    Start,
    Stop,
    Shutdown,
    Reboot,
}

impl PowerAction {
    /// Returns the Proxmox API status action path segment.
    pub const fn as_path_segment(self) -> &'static str {
        match self {
            Self::Start => "start",
            Self::Stop => "stop",
            Self::Shutdown => "shutdown",
            Self::Reboot => "reboot",
        }
    }
}

impl fmt::Display for PowerAction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_path_segment())
    }
}

/// Answer of `GET /api2/json/nodes/{node}/tasks/{upid}/status`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskStatus {
    /// `running` or `stopped`.
    pub status: String,
    /// `OK`, a warning, or why it failed. Only on a task that has stopped.
    #[serde(default)]
    pub exitstatus: Option<String>,
}

impl TaskStatus {
    pub fn is_running(&self) -> bool {
        self.status == "running"
    }

    pub fn succeeded(&self) -> bool {
        let exit = self.exitstatus.as_deref().unwrap_or_default();
        !self.is_running() && (exit == "OK" || exit.starts_with("WARNINGS"))
    }
}

/// Answer of `GET /api2/json/version`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProxmoxVersion {
    /// For example `9.1.4`.
    pub version: String,
}

/// What an entry of `GET /api2/json/cluster/resources` is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ResourceKind {
    Node,
    Qemu,
    Lxc,
    Storage,
    /// A pool, a network zone, or something newer.
    #[serde(other)]
    Other,
}

/// Entry of `GET /api2/json/cluster/resources`, which also lists what is on a node that does
/// not answer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClusterResource {
    #[serde(rename = "type")]
    pub kind: ResourceKind,
    #[serde(default)]
    pub node: String,
    /// `online` or `offline` for a node, `running` or `stopped` for a guest, `available` for a
    /// storage, and `unknown` for what is on a node that does not answer.
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub vmid: Option<u64>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default, deserialize_with = "deserialize_optional_flag")]
    pub template: Option<bool>,
    #[serde(default)]
    pub cpu: Option<f64>,
    #[serde(default)]
    pub storage: Option<String>,
    #[serde(default)]
    pub plugintype: Option<String>,
    #[serde(default)]
    pub disk: Option<u64>,
    #[serde(default)]
    pub maxdisk: Option<u64>,
}

/// Node entry returned from `GET /api2/json/nodes`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProxmoxNode {
    pub node: String,
    pub status: String,
    #[serde(default)]
    pub cpu: Option<f64>,
    #[serde(default)]
    pub maxcpu: Option<u32>,
    #[serde(default)]
    pub mem: Option<u64>,
    #[serde(default)]
    pub maxmem: Option<u64>,
    #[serde(default)]
    pub disk: Option<u64>,
    #[serde(default)]
    pub maxdisk: Option<u64>,
    #[serde(default)]
    pub uptime: Option<u64>,
    #[serde(default)]
    pub level: Option<String>,
    #[serde(default)]
    pub ssl_fingerprint: Option<String>,
}

/// QEMU VM or LXC container entry returned from `/nodes/{node}/{qemu|lxc}`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProxmoxGuest {
    pub vmid: u64,
    #[serde(default)]
    pub name: Option<String>,
    pub status: String,
    #[serde(default)]
    pub cpu: Option<f64>,
    #[serde(default, alias = "maxcpu")]
    pub cpus: Option<f64>,
    #[serde(default)]
    pub mem: Option<u64>,
    #[serde(default)]
    pub maxmem: Option<u64>,
    #[serde(default)]
    pub disk: Option<u64>,
    #[serde(default)]
    pub maxdisk: Option<u64>,
    #[serde(default)]
    pub netin: Option<u64>,
    #[serde(default)]
    pub netout: Option<u64>,
    #[serde(default)]
    pub uptime: Option<u64>,
    #[serde(default, deserialize_with = "deserialize_optional_flag")]
    pub template: Option<bool>,
    #[serde(default)]
    pub tags: Option<String>,
}

/// Storage pool entry returned from `GET /api2/json/nodes/{node}/storage`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProxmoxStorage {
    pub storage: String,
    #[serde(rename = "type", default)]
    pub storage_type: Option<String>,
    #[serde(default)]
    pub content: Option<String>,
    #[serde(default, deserialize_with = "deserialize_optional_flag")]
    pub active: Option<bool>,
    #[serde(default, deserialize_with = "deserialize_optional_flag")]
    pub enabled: Option<bool>,
    #[serde(default, deserialize_with = "deserialize_optional_flag")]
    pub shared: Option<bool>,
    #[serde(default)]
    pub used: Option<u64>,
    #[serde(default)]
    pub avail: Option<u64>,
    #[serde(default)]
    pub total: Option<u64>,
    #[serde(default)]
    pub used_fraction: Option<f64>,
}

/// Snapshot entry returned from `GET /api2/json/nodes/{node}/{qemu|lxc}/{vmid}/snapshot`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProxmoxSnapshot {
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub parent: Option<String>,
    #[serde(default)]
    pub snaptime: Option<i64>,
    #[serde(default, deserialize_with = "deserialize_optional_flag")]
    pub vmstate: Option<bool>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum FlagValue {
    Bool(bool),
    Int(i64),
    Text(String),
}

fn deserialize_optional_flag<'de, D>(deserializer: D) -> Result<Option<bool>, D::Error>
where
    D: Deserializer<'de>,
{
    let value = Option::<FlagValue>::deserialize(deserializer)?;
    match value {
        None => Ok(None),
        Some(FlagValue::Bool(b)) => Ok(Some(b)),
        Some(FlagValue::Int(n)) => Ok(Some(n != 0)),
        Some(FlagValue::Text(s)) => match s.trim().to_ascii_lowercase().as_str() {
            "1" | "true" => Ok(Some(true)),
            "0" | "false" | "" => Ok(Some(false)),
            other => Err(serde::de::Error::custom(format!(
                "invalid boolean flag value: {other}"
            ))),
        },
    }
}
