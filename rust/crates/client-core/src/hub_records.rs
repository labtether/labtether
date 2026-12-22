//! Records with every field the v3 Hub sends about devices, alerts, containers,
//! webhooks, health checks and topology.
//!
//! Each one holds the older summary type and adds the newer fields, so a client can
//! move to it without losing anything. The Hub serializes these same types.

use std::ops::Deref;

use serde::{Deserialize, Serialize};

use crate::endpoints::{
    ActionStepResult, ContainerSummary, HealthCheckSummary, ServiceSummary, TopologyEdgeSummary,
    WebhookSummary,
};
use crate::{AlertSummary, NodeSummary};

/// What a device measured, sent with its latest heartbeat. A value it did not measure is `None`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct NodeMetrics {
    pub cpu_percent: Option<f64>,
    pub memory_percent: Option<f64>,
    pub disk_percent: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub network_rx_bytes_per_sec: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub network_tx_bytes_per_sec: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub temperature_celsius: Option<f64>,
    pub updated_unix: i64,
}

/// A measurement that breaks an alert rule of the Hub now.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RuleBreach {
    /// The rule's own name.
    pub rule: String,
    /// What it watches, such as `cpu_percent`.
    pub metric: String,
    /// `gt`, `gte`, `lt`, `lte` or `eq`.
    pub comparator: String,
    pub threshold: f64,
    /// `critical`, `warning` or `info`.
    pub severity: String,
    pub since_unix: i64,
}

/// A device from `GET /api/v2/nodes`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NodeRecord {
    #[serde(flatten)]
    pub summary: NodeSummary,
    /// What the device is, for example `host`. Absent when the Hub does not know.
    #[serde(default, rename = "type", skip_serializing_if = "Option::is_none")]
    pub device_type: Option<String>,
    /// What reports it: `agent`, or a connector such as `docker`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    /// Whether an agent is connected now, so that commands can be sent.
    #[serde(default)]
    pub connected: bool,
    #[serde(default)]
    pub agent_version: Option<String>,
    #[serde(default)]
    pub metrics: Option<NodeMetrics>,
    /// The alert rules it breaks now.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub breaches: Vec<RuleBreach>,
}

impl From<NodeSummary> for NodeRecord {
    fn from(summary: NodeSummary) -> Self {
        Self {
            summary,
            device_type: None,
            source: None,
            connected: false,
            agent_version: None,
            metrics: None,
            breaches: Vec::new(),
        }
    }
}

/// A record reads like its summary.
impl Deref for NodeRecord {
    type Target = NodeSummary;

    fn deref(&self) -> &NodeSummary {
        &self.summary
    }
}

/// An alert from `GET /api/v2/alerts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlertRecord {
    #[serde(flatten)]
    pub summary: AlertSummary,
    /// `offline` or `status`.
    #[serde(default)]
    pub kind: String,
    /// `critical` or `warning`.
    #[serde(default)]
    pub severity: String,
    #[serde(default)]
    pub started_unix: Option<i64>,
    #[serde(default)]
    pub acknowledged_unix: Option<i64>,
    #[serde(default)]
    pub resolved_unix: Option<i64>,
    /// Whether a silence covers this device now.
    #[serde(default)]
    pub silenced: bool,
}

impl From<AlertSummary> for AlertRecord {
    fn from(summary: AlertSummary) -> Self {
        Self {
            summary,
            kind: String::new(),
            severity: String::new(),
            started_unix: None,
            acknowledged_unix: None,
            resolved_unix: None,
            silenced: false,
        }
    }
}

/// A record reads like its summary.
impl Deref for AlertRecord {
    type Target = AlertSummary;

    fn deref(&self) -> &AlertSummary {
        &self.summary
    }
}

/// A container from `GET /api/v2/containers`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContainerRecord {
    #[serde(flatten)]
    pub summary: ContainerSummary,
    /// The Docker connector that starts, stops and restarts it.
    #[serde(default)]
    pub connector_id: Option<String>,
    /// Whether the Hub can start, stop and restart it.
    #[serde(default)]
    pub can_control: bool,
}

/// A Docker or Portainer host from `GET /api/v2/containers/hosts`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ContainerHostRecord {
    pub connector_id: String,
    pub name: String,
    pub reachable: bool,
    pub container_count: usize,
    pub error: Option<String>,
}

/// The last time a webhook was sent, and whether the other server took it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct WebhookDelivery {
    pub ok: bool,
    pub http_status: Option<u16>,
    pub error: Option<String>,
    pub event: String,
    pub sent_unix: i64,
}

/// A webhook from `GET /api/v2/webhooks`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WebhookRecord {
    #[serde(flatten)]
    pub summary: WebhookSummary,
    #[serde(default)]
    pub last_delivery: Option<WebhookDelivery>,
    /// Stands for what a person can change. A change must name it.
    #[serde(default)]
    pub version: String,
}

/// A health check from `GET /api/v2/synthetic-checks`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HealthCheckRecord {
    #[serde(flatten)]
    pub summary: HealthCheckSummary,
    /// `up`, `down`, `not_checked` or `off`.
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub last_latency_ms: Option<i64>,
    #[serde(default)]
    pub last_error: Option<String>,
    /// Stands for what a person can change. A change must name it.
    #[serde(default)]
    pub version: String,
}

/// A service from `GET /api/v2/web-services`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WebServiceRecord {
    #[serde(flatten)]
    pub summary: ServiceSummary,
    /// `up` or `down` from the newest result of a health check of the same address, or
    /// `not_checked`.
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub checked_unix: Option<i64>,
    /// Stands for what a person can change. A change must name it.
    #[serde(default)]
    pub version: String,
}

/// A connection from `GET /api/v2/edges`, read as "source relation target".
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EdgeRecord {
    #[serde(flatten)]
    pub summary: TopologyEdgeSummary,
    /// The relation in words, for example "Hosted on".
    #[serde(default)]
    pub label: String,
}

/// One step of a run, with what the device printed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunStep {
    #[serde(flatten)]
    pub result: ActionStepResult,
    #[serde(default)]
    pub output: String,
}

/// Answer to running a schedule now.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ScheduleRun {
    pub schedule_id: String,
    /// `succeeded` or `failed`.
    pub status: String,
    pub steps: Vec<RunStep>,
}

/// What one device answered when an update plan ran.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct UpdateTargetResult {
    pub asset_id: String,
    /// `succeeded` or `failed`.
    pub status: String,
    pub error: Option<String>,
}
