//! Request and response data models for the fleet API sub-router.

use labtether_client_core::hub_records::{RunStep, UpdateTargetResult, WebhookDelivery};
use std::fmt;

use serde::{Deserialize, Serialize};

pub(crate) const MAX_NAME_LEN: usize = 120;
pub(crate) const MAX_LONG_NAME_LEN: usize = 200;
pub(crate) const MAX_ID_LEN: usize = 128;
pub(crate) const MAX_TARGET_LEN: usize = 255;
pub(crate) const MAX_DESC_LEN: usize = 1_000;
pub(crate) const MAX_COMMAND_LEN: usize = 4_096;
pub(crate) const MAX_URL_LEN: usize = 4_096;
pub(crate) const MAX_SECRET_LEN: usize = 4_096;
pub(crate) const MAX_CRON_LEN: usize = 128;
pub(crate) const MAX_REL_LEN: usize = 64;
pub(crate) const MAX_SCOPE_LEN: usize = 32;
pub(crate) const MAX_EVENT_LEN: usize = 128;
pub(crate) const MAX_STEPS: usize = 50;
pub(crate) const MAX_EVENTS: usize = 64;
pub(crate) const MAX_PLAN_TARGETS: usize = 100;
pub(crate) const MAX_PLAN_SCOPES: usize = 24;
pub(crate) const MAX_SCHEDULE_TARGETS: usize = 500;
pub(crate) const MAX_GROUP_ASSETS: usize = 500;

fn default_true() -> bool {
    true
}

fn default_service_state() -> String {
    "running".to_owned()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MaintenanceWindowRecord {
    pub id: String,
    pub group_id: String,
    pub name: String,
    pub start_unix: i64,
    pub end_unix: i64,
    pub suppress_alerts: bool,
    pub block_actions: bool,
    pub block_updates: bool,
    pub created_unix: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupMaintenanceRequest {
    pub name: String,
    pub start_unix: i64,
    pub end_unix: i64,
    #[serde(default = "default_true")]
    pub suppress_alerts: bool,
    #[serde(default)]
    pub block_actions: bool,
    #[serde(default)]
    pub block_updates: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupRecord {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub slug: String,
    pub description: String,
    pub asset_ids: Vec<String>,
    #[serde(default)]
    pub node_count: u32,
    pub maintenance_windows: Vec<MaintenanceWindowRecord>,
    pub created_unix: i64,
    #[serde(default)]
    pub updated_unix: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateGroupRequest {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub asset_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TopologyEdge {
    pub id: String,
    pub source_asset_id: String,
    pub target_asset_id: String,
    pub relationship_type: String,
    pub label: String,
    pub created_unix: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateTopologyEdgeRequest {
    pub source_asset_id: String,
    pub target_asset_id: String,
    pub relationship_type: String,
    #[serde(default)]
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TopologySnapshot {
    pub nodes: Vec<String>,
    pub edges: Vec<TopologyEdge>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServiceRecord {
    pub id: String,
    pub asset_id: String,
    pub name: String,
    pub state: String,
    pub protocol: String,
    pub port: Option<u16>,
    pub created_unix: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateServiceRequest {
    pub asset_id: String,
    pub name: String,
    #[serde(default = "default_service_state")]
    pub state: String,
    #[serde(default)]
    pub protocol: String,
    #[serde(default)]
    pub port: Option<u16>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActionStep {
    pub name: String,
    pub target: String,
    pub command: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedActionRecord {
    pub id: String,
    pub name: String,
    pub description: String,
    pub steps: Vec<ActionStep>,
    #[serde(default)]
    pub step_count: u32,
    #[serde(default)]
    pub targets: Vec<String>,
    #[serde(default)]
    pub created_by: String,
    pub created_unix: i64,
    pub last_run_id: Option<String>,
    pub last_run_unix: Option<i64>,
    /// `succeeded` or `failed`.
    #[serde(default)]
    pub last_run_status: Option<String>,
    #[serde(default)]
    pub last_run_error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateSavedActionRequest {
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub steps: Vec<ActionStep>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActionRunRecord {
    pub id: String,
    pub action_id: String,
    pub status: String,
    pub step_count: usize,
    pub created_unix: i64,
    #[serde(default)]
    pub steps: Vec<RunStep>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScheduleRecord {
    pub id: String,
    pub name: String,
    pub cron_expr: String,
    pub command: String,
    pub action_id: Option<String>,
    pub targets: Vec<String>,
    pub enabled: bool,
    #[serde(default)]
    pub created_by: String,
    #[serde(skip)]
    pub owner_user_id: Option<String>,
    #[serde(skip)]
    pub created_by_key_id: Option<String>,
    pub created_unix: i64,
    #[serde(default)]
    pub last_run_unix: Option<i64>,
    #[serde(default)]
    pub next_run_unix: Option<i64>,
    /// `succeeded` or `failed`.
    #[serde(default)]
    pub last_run_status: Option<String>,
    #[serde(default)]
    pub last_error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateScheduleRequest {
    pub name: String,
    pub cron_expr: String,
    #[serde(default)]
    pub command: String,
    #[serde(default)]
    pub action_id: Option<String>,
    #[serde(default)]
    pub targets: Vec<String>,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

/// Its `Debug` output redacts `url`, which often has a token in it.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WebhookRecord {
    pub id: String,
    pub name: String,
    pub url: String,
    pub events: Vec<String>,
    pub has_secret: bool,
    pub enabled: bool,
    #[serde(default)]
    pub created_by: String,
    #[serde(skip)]
    pub owner_user_id: Option<String>,
    #[serde(skip)]
    pub created_by_key_id: Option<String>,
    pub created_unix: i64,
    #[serde(default)]
    pub last_triggered_unix: Option<i64>,
    #[serde(default)]
    pub last_delivery: Option<WebhookDelivery>,
}

impl fmt::Debug for WebhookRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WebhookRecord")
            .field("id", &self.id)
            .field("name", &self.name)
            .field("url", &"[REDACTED]")
            .field("events", &self.events)
            .field("has_secret", &self.has_secret)
            .field("enabled", &self.enabled)
            .finish_non_exhaustive()
    }
}

/// Its `Debug` output redacts `url` and `secret`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateWebhookRequest {
    pub name: String,
    pub url: String,
    #[serde(default)]
    pub events: Vec<String>,
    #[serde(default)]
    pub secret: String,
    /// Asks the Hub to make the secret. The answer holds it this once.
    #[serde(default)]
    pub make_secret: bool,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

impl fmt::Debug for CreateWebhookRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CreateWebhookRequest")
            .field("name", &self.name)
            .field("url", &"[REDACTED]")
            .field("events", &self.events)
            .field("secret", &"[REDACTED]")
            .field("make_secret", &self.make_secret)
            .field("enabled", &self.enabled)
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdatePlanRecord {
    pub id: String,
    pub name: String,
    pub targets: Vec<String>,
    pub scopes: Vec<String>,
    pub notes: String,
    pub status: String,
    pub created_unix: i64,
    #[serde(default)]
    pub results: Vec<UpdateTargetResult>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateUpdatePlanRequest {
    pub name: String,
    pub targets: Vec<String>,
    pub scopes: Vec<String>,
    #[serde(default)]
    pub notes: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupRestoreResponse {
    pub restored: bool,
    pub assets: usize,
    pub alerts: usize,
    /// The Hub takes no more requests until it is restarted.
    pub restart_required: bool,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    /// A `{:?}` in a log line must not give the webhook's secret or its address away.
    #[test]
    fn a_webhook_in_a_log_line_shows_no_secret() {
        let request: CreateWebhookRequest = serde_json::from_value(json!({
            "name": "Chat",
            "url": "https://chat.example.com/hooks/url-token",
            "secret": "signing-secret",
        }))
        .expect("request");
        let record: WebhookRecord = serde_json::from_value(json!({
            "id": "webhook-1",
            "name": "Chat",
            "url": "https://chat.example.com/hooks/url-token",
            "events": [],
            "has_secret": true,
            "enabled": true,
            "created_unix": 1,
        }))
        .expect("record");

        let shown = format!("{request:?} {record:?}");
        assert!(shown.contains("Chat"), "{shown}");
        assert!(!shown.contains("signing-secret"), "{shown}");
        assert!(!shown.contains("url-token"), "{shown}");
    }
}
