//! Agent version and measurements from a device's latest heartbeat.

use std::collections::BTreeMap;
use std::ops::RangeInclusive;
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
    pub network_rx_bytes_per_sec: Option<f64>,
    pub network_tx_bytes_per_sec: Option<f64>,
    pub temperature_celsius: Option<f64>,
    pub updated_unix: i64,
}

impl DeviceMetrics {
    /// Names of the values in alert rules and in the history.
    pub const NAMES: [&str; 6] = [
        "cpu_percent",
        "memory_percent",
        "disk_percent",
        "network_rx_bytes_per_sec",
        "network_tx_bytes_per_sec",
        "temperature_celsius",
    ];

    /// The values that were measured, by name.
    pub fn values(&self) -> impl Iterator<Item = (&'static str, f64)> {
        let values = [
            self.cpu_percent,
            self.memory_percent,
            self.disk_percent,
            self.network_rx_bytes_per_sec,
            self.network_tx_bytes_per_sec,
            self.temperature_celsius,
        ];
        Self::NAMES
            .into_iter()
            .zip(values)
            .filter_map(|(name, value)| Some((name, value?)))
    }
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

    /// Drops what a device said, for one that was removed.
    pub fn forget(&self, asset_id: &str) {
        let mut inner = self.inner.write().unwrap_or_else(|err| err.into_inner());
        inner.remove(asset_id);
    }

    /// What the devices measured at `since` or later.
    pub fn metrics_since(&self, since: i64) -> Vec<(String, DeviceMetrics)> {
        let inner = self.inner.read().unwrap_or_else(|err| err.into_inner());
        let fresh = inner.iter().filter_map(|(id, details)| {
            let metrics = details.metrics.as_ref()?;
            (metrics.updated_unix >= since).then(|| (id.clone(), metrics.clone()))
        });
        fresh.collect()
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

/// Hotter than any part of a running computer.
const MAX_CELSIUS: f64 = 200.0;
/// More than any network card of a homelab: 10 TB/s.
const MAX_BYTES_PER_SEC: f64 = 1e13;

/// Returns `None` when the agent measured nothing, so that no reader mistakes it for 0%.
fn read_metrics(metadata: &BTreeMap<String, String>, now: i64) -> Option<DeviceMetrics> {
    let number = |key: &str, range: RangeInclusive<f64>| {
        let value = metadata.get(key)?.trim().parse::<f64>().ok()?;
        range.contains(&value).then_some(value)
    };
    let metrics = DeviceMetrics {
        cpu_percent: number("cpu_percent", 0.0..=100.0),
        memory_percent: number("memory_percent", 0.0..=100.0),
        disk_percent: number("disk_percent", 0.0..=100.0),
        network_rx_bytes_per_sec: number("network_rx_bytes_per_sec", 0.0..=MAX_BYTES_PER_SEC),
        network_tx_bytes_per_sec: number("network_tx_bytes_per_sec", 0.0..=MAX_BYTES_PER_SEC),
        temperature_celsius: number("temp_celsius", -MAX_CELSIUS..=MAX_CELSIUS),
        updated_unix: now,
    };
    let measured = metrics.values().next().is_some();
    measured.then_some(metrics)
}
