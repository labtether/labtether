//! Typed models for Unraid GraphQL API (`unraid-api` `/graphql`) responses and actions.

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

/// Lifecycle actions supported on Unraid VMs via GraphQL `mutation { vm { ... } }`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnraidVmAction {
    Start,
    Stop,
    Reboot,
    ForceStop,
}

impl UnraidVmAction {
    pub(crate) const fn field(self) -> &'static str {
        match self {
            Self::Start => "start",
            Self::Stop => "stop",
            Self::Reboot => "reboot",
            Self::ForceStop => "forceStop",
        }
    }
}

/// Lifecycle actions supported on Unraid Docker containers via GraphQL `mutation { docker { ... } }`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnraidContainerAction {
    Start,
    Stop,
    Restart,
}

impl UnraidContainerAction {
    pub(crate) const fn field(self) -> &'static str {
        match self {
            Self::Start => "start",
            Self::Stop => "stop",
            Self::Restart => "restart",
        }
    }
}

/// Combined server inventory returned by [`crate::UnraidClient::snapshot`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnraidSnapshot {
    pub hostname: String,
    pub version: String,
    pub array_state: String,
    pub array_capacity: Option<UnraidArrayCapacity>,
    pub array_disks: Vec<UnraidArrayDisk>,
    pub cache_disks: Vec<UnraidArrayDisk>,
    pub parity_disks: Vec<UnraidArrayDisk>,
    pub physical_disks: Vec<UnraidPhysicalDisk>,
    pub containers: Vec<UnraidContainer>,
    pub vms: Vec<UnraidVm>,
}

/// Array byte capacity derived from Unraid's `array.capacity.kilobytes`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnraidArrayCapacity {
    pub used_bytes: Option<u64>,
    pub total_bytes: Option<u64>,
    pub free_bytes: Option<u64>,
}

/// Array, cache, or parity slot reported by `array { disks caches parities }`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnraidArrayDisk {
    pub name: String,
    pub device: String,
    pub status: String,
    pub temp_c: Option<i64>,
    pub num_errors: u64,
    pub fs_used_bytes: Option<u64>,
    pub fs_size_bytes: Option<u64>,
    pub kind: String,
}

/// Physical disk SMART and temperature status from root `disks`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnraidPhysicalDisk {
    pub device: String,
    pub name: String,
    pub vendor: String,
    pub size_bytes: Option<u64>,
    pub temperature_c: Option<i64>,
    pub smart_status: String,
    pub interface_type: String,
}

/// Docker container port mapping from Unraid GraphQL `docker.containers.ports`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnraidContainerPort {
    pub private_port: u16,
    pub public_port: u16,
    pub port_type: String,
}

/// Docker container reported by Unraid GraphQL `docker.containers`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnraidContainer {
    pub id: String,
    pub names: Vec<String>,
    pub image: String,
    pub state: String,
    pub status: String,
    pub ports: Vec<UnraidContainerPort>,
}

/// Virtual machine reported by Unraid GraphQL `vms.domains`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnraidVm {
    pub id: String,
    pub name: String,
    pub state: String,
}

// --- Wire deserialization helpers for Unraid's GraphQL JSON ---

#[derive(Debug, Deserialize)]
pub(crate) struct GraphQlError {
    #[serde(default)]
    pub message: String,
    #[serde(default)]
    pub extensions: Option<Value>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct GraphQlEnvelope<T> {
    pub data: Option<T>,
    #[serde(default)]
    pub errors: Vec<GraphQlError>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(crate) struct CoreData {
    pub info: Option<WireInfo>,
    pub array: Option<WireArray>,
    pub disks: Option<Vec<WirePhysicalDisk>>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(crate) struct WireInfo {
    pub os: Option<WireOs>,
    pub versions: Option<WireVersions>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(crate) struct WireOs {
    pub hostname: Option<String>,
    pub distro: Option<String>,
    pub release: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(crate) struct WireVersions {
    pub core: Option<WireCoreVersions>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(crate) struct WireCoreVersions {
    pub unraid: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(crate) struct WireArray {
    pub state: Option<String>,
    pub capacity: Option<WireArrayCapacity>,
    pub disks: Option<Vec<WireArrayDisk>>,
    pub caches: Option<Vec<WireArrayDisk>>,
    pub parities: Option<Vec<WireArrayDisk>>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(crate) struct WireArrayCapacity {
    pub kilobytes: Option<WireCapacityStrings>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(crate) struct WireCapacityStrings {
    #[serde(deserialize_with = "de_opt_u64")]
    pub free: Option<u64>,
    #[serde(deserialize_with = "de_opt_u64")]
    pub used: Option<u64>,
    #[serde(deserialize_with = "de_opt_u64")]
    pub total: Option<u64>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct WireArrayDisk {
    pub name: Option<String>,
    pub device: Option<String>,
    pub status: Option<String>,
    #[serde(deserialize_with = "de_opt_i64")]
    pub temp: Option<i64>,
    #[serde(deserialize_with = "de_opt_u64")]
    pub num_errors: Option<u64>,
    #[serde(deserialize_with = "de_opt_u64")]
    pub fs_used: Option<u64>,
    #[serde(deserialize_with = "de_opt_u64")]
    pub fs_size: Option<u64>,
    #[serde(rename = "type")]
    pub kind: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct WirePhysicalDisk {
    pub device: Option<String>,
    pub name: Option<String>,
    pub vendor: Option<String>,
    #[serde(deserialize_with = "de_opt_u64")]
    pub size: Option<u64>,
    #[serde(deserialize_with = "de_opt_i64")]
    pub temperature: Option<i64>,
    pub smart_status: Option<String>,
    pub interface_type: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(crate) struct DockerData {
    pub docker: Option<WireDocker>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(crate) struct WireDocker {
    pub containers: Option<Vec<WireDockerContainer>>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(crate) struct WireDockerContainer {
    pub id: String,
    pub names: Vec<String>,
    pub image: Option<String>,
    pub state: Option<String>,
    pub status: Option<String>,
    pub ports: Option<Vec<WireContainerPort>>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct WireContainerPort {
    pub private_port: Option<u16>,
    pub public_port: Option<u16>,
    #[serde(rename = "type")]
    pub port_type: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(crate) struct VmsData {
    pub vms: Option<WireVms>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(crate) struct WireVms {
    pub domains: Option<Vec<WireVmDomain>>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(crate) struct WireVmDomain {
    pub id: String,
    pub name: Option<String>,
    pub state: Option<String>,
}

fn de_opt_u64<'de, D>(deserializer: D) -> Result<Option<u64>, D::Error>
where
    D: Deserializer<'de>,
{
    let value: Option<Value> = Option::deserialize(deserializer)?;
    Ok(match value {
        Some(Value::Number(n)) => n.as_u64().or_else(|| {
            n.as_f64()
                .filter(|f| f.is_finite() && *f >= 0.0)
                .map(|f| f as u64)
        }),
        Some(Value::String(s)) => s.trim().parse::<u64>().ok(),
        _ => None,
    })
}

fn de_opt_i64<'de, D>(deserializer: D) -> Result<Option<i64>, D::Error>
where
    D: Deserializer<'de>,
{
    let value: Option<Value> = Option::deserialize(deserializer)?;
    Ok(match value {
        Some(Value::Number(n)) => n
            .as_i64()
            .or_else(|| n.as_f64().filter(|f| f.is_finite()).map(|f| f as i64)),
        Some(Value::String(s)) => s.trim().parse::<i64>().ok(),
        _ => None,
    })
}
