//! Request and response models for Hub admin API routes.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

fn yes() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorResponse {
    pub error: String,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WhoamiResponse {
    pub user_id: String,
    pub role: String,
    pub auth_type: String,
    pub scopes: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct UserRecord {
    pub id: String,
    pub username: String,
    pub role: String,
    pub auth_provider: String,
    pub created_unix: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ApiKeyRecord {
    pub id: String,
    pub name: String,
    pub role: String,
    pub scopes: Vec<String>,
    pub allowed_assets: Vec<String>,
    pub created_unix: i64,
    pub expires_unix: Option<i64>,
    pub revoked: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AlertRule {
    #[serde(default)]
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub kind: String,
    pub metric: String,
    #[serde(default)]
    pub comparator: String,
    pub threshold: f64,
    #[serde(default)]
    pub severity: String,
    #[serde(default)]
    pub asset_id: Option<String>,
    #[serde(default)]
    pub target_scope: String,
    #[serde(default = "yes")]
    pub enabled: bool,
    #[serde(default)]
    pub created_unix: i64,
    #[serde(default)]
    pub updated_unix: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AlertSilence {
    pub id: String,
    pub matcher: String,
    #[serde(default)]
    pub matchers: BTreeMap<String, String>,
    pub reason: String,
    pub created_by: String,
    pub starts_unix: i64,
    pub ends_unix: i64,
    pub created_unix: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct LogEntry {
    pub id: String,
    pub asset_id: String,
    pub level: String,
    pub source: String,
    pub message: String,
    pub timestamp_unix: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditEvent {
    pub id: String,
    pub event_type: String,
    pub actor_id: String,
    pub target: String,
    pub decision: String,
    pub summary: String,
    pub timestamp_unix: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HealthCheck {
    pub name: String,
    pub status: String,
    pub detail: String,
    pub checked_unix: i64,
}
