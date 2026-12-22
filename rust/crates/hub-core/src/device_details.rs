//! Agent version and measurements from a device's latest heartbeat.

use std::collections::BTreeMap;
use std::sync::RwLock;

use labtether_protocol::HeartbeatData;
use serde::{Deserialize, Serialize};

use crate::agent_update_report::AgentUpdateReport;

/// Measurements a device sent with its latest heartbeat.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DeviceMetrics {
    pub cpu_percent: Option<f64>,
    pub memory_percent: Option<f64>,
    pub disk_percent: Option<f64>,
    pub updated_unix: i64,
}

/// What the latest heartbeat said besides the status.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DeviceDetails {
    pub agent_version: Option<String>,
    pub metrics: Option<DeviceMetrics>,
    pub agent_update: AgentUpdateReport,
}

/// Details of the devices heard since the Hub started.
#[derive(Debug, Default)]
pub struct DeviceDetailsRegistry {
    inner: RwLock<BTreeMap<String, DeviceDetails>>,
}

impl DeviceDetailsRegistry {
    pub fn record(&self, asset_id: &str, heartbeat: &HeartbeatData, now: i64) {
        let details = DeviceDetails {
            agent_version: heartbeat
                .metadata
                .get("agent_version")
                .map(|version| version.trim().to_owned())
                .filter(|version| !version.is_empty()),
            metrics: read_metrics(&heartbeat.metadata, now),
            agent_update: AgentUpdateReport::of(heartbeat),
        };
        self.inner
            .write()
            .unwrap_or_else(|err| err.into_inner())
            .insert(asset_id.to_owned(), details);
    }

    pub fn get(&self, asset_id: &str) -> DeviceDetails {
        self.inner
            .read()
            .unwrap_or_else(|err| err.into_inner())
            .get(asset_id)
            .cloned()
            .unwrap_or_default()
    }
}

/// The type or source a device reports, or `None` when it is empty or unusable as a label.
pub(crate) fn reported_label(raw: &str) -> Option<String> {
    let label = raw.trim().to_ascii_lowercase();
    let usable = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_');
    (!label.is_empty() && label.len() <= 64 && label.chars().all(usable)).then_some(label)
}

/// Returns `None` when the agent measured nothing, so that no reader mistakes it for 0%.
fn read_metrics(metadata: &BTreeMap<String, String>, now: i64) -> Option<DeviceMetrics> {
    let percent = |key: &str| {
        metadata
            .get(key)
            .and_then(|raw| raw.trim().parse::<f64>().ok())
            .filter(|value| (0.0..=100.0).contains(value))
    };
    let metrics = DeviceMetrics {
        cpu_percent: percent("cpu_percent"),
        memory_percent: percent("memory_percent"),
        disk_percent: percent("disk_percent"),
        updated_unix: now,
    };
    (metrics.cpu_percent.is_some()
        || metrics.memory_percent.is_some()
        || metrics.disk_percent.is_some())
    .then_some(metrics)
}
