//! Request and response models for Hub admin API routes.

use std::collections::BTreeMap;
use std::fmt;

use serde::{Deserialize, Serialize};

use crate::audit_log::AuditEntry;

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
    #[serde(default)]
    pub key_id: Option<String>,
    pub scopes: Vec<String>,
    #[serde(default)]
    pub allowed_assets: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct UserRecord {
    pub id: String,
    pub username: String,
    pub display_name: String,
    pub role: String,
    /// `local`, or `oidc` for a person at a sign-in provider.
    pub auth_provider: String,
    pub disabled: bool,
    /// `false` for an account an older Hub stored without a password.
    pub can_sign_in: bool,
    /// Needs a code from an authenticator app after the password.
    pub two_factor: bool,
    pub created_unix: i64,
}

/// Body of `POST /api/v2/users`. Its `Debug` output redacts `password`.
#[derive(Clone, Default, Deserialize)]
#[serde(default)]
pub struct CreateUserRequest {
    pub username: String,
    pub display_name: String,
    pub role: String,
    pub password: String,
}

impl fmt::Debug for CreateUserRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CreateUserRequest")
            .field("username", &self.username)
            .field("role", &self.role)
            .field("password", &"[REDACTED]")
            .finish_non_exhaustive()
    }
}

/// Body of `PUT /api/v2/users/{id}/role`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct ChangeRoleRequest {
    pub role: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ApiKeyRecord {
    pub id: String,
    pub name: String,
    pub role: String,
    pub scopes: Vec<String>,
    pub allowed_assets: Vec<String>,
    /// First characters of the key, to tell keys apart. Not a secret.
    pub prefix: String,
    pub created_by: String,
    pub created_unix: i64,
    pub last_used_unix: Option<i64>,
    pub expires_unix: Option<i64>,
    pub revoked: bool,
}

/// Body of `POST /api/v2/api-keys`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct CreateApiKeyRequest {
    pub name: String,
    pub role: String,
    pub scopes: Vec<String>,
    pub allowed_assets: Vec<String>,
    pub expires_unix: Option<i64>,
}

/// Answer to `POST /api/v2/api-keys`, the only one that holds the secret.
#[derive(Clone, Serialize)]
pub struct CreatedApiKey {
    #[serde(flatten)]
    pub key: ApiKeyRecord,
    pub secret: String,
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
    /// How long the limit must be passed before an alert opens.
    #[serde(default)]
    pub for_secs: u64,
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

/// Body of `POST /api/v2/alerts/silences`: a device, a rule, or a `matcher`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct CreateSilenceRequest {
    pub asset_id: Option<String>,
    pub rule_id: Option<String>,
    pub matcher: String,
    pub matchers: BTreeMap<String, String>,
    pub reason: String,
    pub starts_unix: i64,
    pub ends_unix: i64,
    pub duration_seconds: Option<i64>,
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

impl From<AuditEntry> for AuditEvent {
    fn from(entry: AuditEntry) -> Self {
        Self {
            id: entry.id,
            event_type: entry.action,
            actor_id: entry.actor,
            target: entry.target,
            decision: entry.outcome,
            summary: entry.detail,
            timestamp_unix: entry.created_unix,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HealthCheck {
    pub name: String,
    pub status: String,
    pub detail: String,
    pub checked_unix: i64,
}
