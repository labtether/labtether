//! Typed response models for TrueNAS REST API v2.0 and Proxmox Backup Server.

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

/// Host summary returned by TrueNAS `GET /api/v2.0/system/info`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TrueNasSystemInfo {
    #[serde(default)]
    pub hostname: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub cores: Option<u32>,
    #[serde(default)]
    pub physmem: Option<u64>,
    #[serde(default)]
    pub uptime: Option<String>,
    #[serde(default)]
    pub uptime_seconds: Option<f64>,
    #[serde(default)]
    pub loadavg: Vec<f64>,
    #[serde(default)]
    pub ecc_memory: Option<bool>,
}

/// Last or active scrub/scan state embedded inside [`TrueNasPool`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TrueNasPoolScan {
    #[serde(default)]
    pub function: Option<String>,
    #[serde(default)]
    pub state: Option<String>,
    #[serde(default)]
    pub errors: Option<u64>,
    #[serde(default)]
    pub percentage: Option<f64>,
}

/// ZFS storage pool returned by TrueNAS `GET /api/v2.0/pool`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TrueNasPool {
    pub id: u64,
    pub name: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub healthy: bool,
    #[serde(default)]
    pub size: Option<u64>,
    #[serde(default)]
    pub allocated: Option<u64>,
    #[serde(default)]
    pub free: Option<u64>,
    #[serde(default, deserialize_with = "deserialize_opt_string_prop")]
    pub fragmentation: Option<String>,
    #[serde(default)]
    pub scan: Option<TrueNasPoolScan>,
}

/// ZFS dataset returned by TrueNAS `GET /api/v2.0/pool/dataset`.
///
/// Property fields accept both raw JSON scalars and TrueNAS property wrapper
/// objects (`{"value": ..., "rawvalue": ..., "parsed": ...}`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrueNasDataset {
    #[serde(default)]
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub pool: Option<String>,
    #[serde(default, rename = "type")]
    pub dataset_type: Option<String>,
    #[serde(default, deserialize_with = "deserialize_opt_string_prop")]
    pub mountpoint: Option<String>,
    #[serde(default, deserialize_with = "deserialize_opt_u64_prop")]
    pub used: Option<u64>,
    #[serde(default, deserialize_with = "deserialize_opt_u64_prop")]
    pub available: Option<u64>,
    #[serde(default, deserialize_with = "deserialize_opt_u64_prop")]
    pub quota: Option<u64>,
    #[serde(default, deserialize_with = "deserialize_opt_bool_prop")]
    pub readonly: Option<bool>,
    #[serde(default, deserialize_with = "deserialize_opt_string_prop")]
    pub compression: Option<String>,
}

/// ZFS snapshot returned by TrueNAS `GET /api/v2.0/zfs/snapshot`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrueNasSnapshot {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub dataset: String,
    #[serde(default)]
    pub snapshot_name: Option<String>,
    #[serde(default)]
    pub pool: Option<String>,
    #[serde(default, deserialize_with = "deserialize_opt_u64_prop")]
    pub used: Option<u64>,
    #[serde(default, deserialize_with = "deserialize_opt_u64_prop")]
    pub referenced: Option<u64>,
}

/// Protocol kind for a TrueNAS file share.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TrueNasShareKind {
    Smb,
    Nfs,
}

/// SMB or NFS share returned by TrueNAS `/api/v2.0/sharing/{smb,nfs}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrueNasShare {
    pub id: u64,
    pub kind: TrueNasShareKind,
    pub name: String,
    pub path: String,
    pub enabled: bool,
    pub comment: Option<String>,
}

/// Alert entry returned by TrueNAS `GET /api/v2.0/alert/list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrueNasAlert {
    #[serde(default)]
    pub uuid: String,
    #[serde(default)]
    pub level: String,
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub klass: Option<String>,
    #[serde(default)]
    pub formatted: Option<String>,
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    pub dismissed: bool,
    #[serde(default)]
    pub node: Option<String>,
}

/// Datastore summary returned by PBS `GET /api2/json/admin/datastore`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PbsDatastore {
    pub store: String,
    #[serde(default)]
    pub comment: Option<String>,
    #[serde(default, rename = "mount-status")]
    pub mount_status: Option<String>,
    #[serde(default)]
    pub maintenance: Option<String>,
}

/// Garbage-collection summary embedded inside [`PbsDatastoreStatus`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PbsDatastoreGcStatus {
    #[serde(default)]
    pub upid: Option<String>,
    #[serde(default, rename = "removed-bytes")]
    pub removed_bytes: Option<u64>,
    #[serde(default, rename = "pending-bytes")]
    pub pending_bytes: Option<u64>,
    #[serde(default, rename = "removed-chunks")]
    pub removed_chunks: Option<u64>,
    #[serde(default, rename = "pending-chunks")]
    pub pending_chunks: Option<u64>,
}

/// Datastore capacity and health returned by PBS `GET /api2/json/admin/datastore/{store}/status`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PbsDatastoreStatus {
    #[serde(default)]
    pub store: String,
    #[serde(default)]
    pub total: Option<u64>,
    #[serde(default)]
    pub used: Option<u64>,
    #[serde(default)]
    pub avail: Option<u64>,
    #[serde(default, rename = "mount-status")]
    pub mount_status: Option<String>,
    #[serde(default, rename = "gc-status")]
    pub gc_status: Option<PbsDatastoreGcStatus>,
}

/// Answer of PBS `GET /api2/json/version`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PbsVersion {
    /// For example `4.1`.
    pub version: String,
    /// For example `2`.
    #[serde(default)]
    pub release: String,
}

/// Entry of PBS `GET /api2/json/status/datastore-usage`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PbsDatastoreUsage {
    pub store: String,
    #[serde(default)]
    pub total: Option<u64>,
    #[serde(default)]
    pub used: Option<u64>,
    /// Why PBS cannot read the datastore, for example because it is not mounted.
    #[serde(default)]
    pub error: Option<String>,
}

/// Backup group returned by PBS `GET /api2/json/admin/datastore/{store}/groups`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PbsBackupGroup {
    #[serde(default)]
    pub ns: Option<String>,
    #[serde(rename = "backup-type")]
    pub backup_type: String,
    #[serde(rename = "backup-id")]
    pub backup_id: String,
    #[serde(default, rename = "backup-count")]
    pub backup_count: Option<u64>,
    #[serde(default, rename = "last-backup")]
    pub last_backup: Option<i64>,
    #[serde(default)]
    pub comment: Option<String>,
    #[serde(default)]
    pub owner: Option<String>,
    #[serde(default)]
    pub files: Vec<String>,
}

/// Task entry returned by PBS `GET /api2/json/nodes/localhost/tasks`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PbsTask {
    pub upid: String,
    #[serde(default)]
    pub node: String,
    #[serde(default)]
    pub worker_type: String,
    #[serde(default)]
    pub worker_id: Option<String>,
    #[serde(default)]
    pub user: Option<String>,
    #[serde(default)]
    pub starttime: Option<i64>,
    #[serde(default)]
    pub endtime: Option<i64>,
    #[serde(default)]
    pub status: Option<String>,
}

fn deserialize_opt_string_prop<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
where
    D: Deserializer<'de>,
{
    let value = Option::<Value>::deserialize(deserializer)?;
    Ok(value.as_ref().and_then(extract_string_prop))
}

fn extract_string_prop(value: &Value) -> Option<String> {
    match value {
        Value::String(s) => {
            let trimmed = s.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_owned())
        }
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        Value::Object(map) => ["parsed", "value", "rawvalue"]
            .into_iter()
            .filter_map(|key| map.get(key))
            .find_map(extract_string_prop),
        Value::Null | Value::Array(_) => None,
    }
}

fn deserialize_opt_u64_prop<'de, D>(deserializer: D) -> Result<Option<u64>, D::Error>
where
    D: Deserializer<'de>,
{
    let value = Option::<Value>::deserialize(deserializer)?;
    Ok(value.as_ref().and_then(extract_u64_prop))
}

fn extract_u64_prop(value: &Value) -> Option<u64> {
    match value {
        Value::Number(n) => n.as_u64(),
        Value::String(s) => s.trim().parse::<u64>().ok(),
        Value::Object(map) => ["rawvalue", "parsed", "value"]
            .into_iter()
            .filter_map(|key| map.get(key))
            .find_map(extract_u64_prop),
        Value::Null | Value::Bool(_) | Value::Array(_) => None,
    }
}

fn deserialize_opt_bool_prop<'de, D>(deserializer: D) -> Result<Option<bool>, D::Error>
where
    D: Deserializer<'de>,
{
    let value = Option::<Value>::deserialize(deserializer)?;
    Ok(value.as_ref().and_then(extract_bool_prop))
}

fn extract_bool_prop(value: &Value) -> Option<bool> {
    match value {
        Value::Bool(b) => Some(*b),
        Value::Number(n) => n
            .as_i64()
            .map(|v| v != 0)
            .or_else(|| n.as_u64().map(|v| v != 0)),
        Value::String(s) => match s.trim().to_ascii_lowercase().as_str() {
            "1" | "true" | "yes" | "on" => Some(true),
            "0" | "false" | "no" | "off" => Some(false),
            _ => None,
        },
        Value::Object(map) => ["parsed", "value", "rawvalue"]
            .into_iter()
            .filter_map(|key| map.get(key))
            .find_map(extract_bool_prop),
        Value::Null | Value::Array(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::TrueNasDataset;

    /// Risk: TrueNAS wraps ZFS dataset properties in `{value, rawvalue, parsed}`
    /// objects; failing to unwrap them breaks dataset discovery against live hosts.
    #[test]
    fn unwraps_truenas_nested_and_scalar_dataset_properties() {
        let wrapped = r#"{
            "id": "tank/data",
            "name": "tank/data",
            "mountpoint": {"value": "/mnt/tank/data", "rawvalue": "/mnt/tank/data"},
            "used": {"value": "4.00 GiB", "rawvalue": "4294967296", "parsed": 4294967296},
            "quota": {"value": "none", "rawvalue": "0", "parsed": null},
            "readonly": {"value": "off", "rawvalue": "off", "parsed": false},
            "compression": "lz4"
        }"#;
        let ds: TrueNasDataset = serde_json::from_str(wrapped).expect("decode dataset");
        assert_eq!(ds.mountpoint.as_deref(), Some("/mnt/tank/data"));
        assert_eq!(ds.used, Some(4_294_967_296));
        assert_eq!(ds.quota, Some(0));
        assert_eq!(ds.readonly, Some(false));
        assert_eq!(ds.compression.as_deref(), Some("lz4"));
    }
}
