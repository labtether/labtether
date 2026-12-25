//! Additional UniFFI record types mirroring `labtether_client_core::endpoints` DTOs.

use std::collections::HashMap;
use std::fmt;

use labtether_client_core::endpoints::{
    AlertRuleSummary, AlertSilenceSummary, TopologyEdgeSummary, WebhookSummary,
};

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct MobileTopologyEdge {
    pub id: String,
    pub source_asset_id: String,
    pub target_asset_id: String,
    pub relationship_type: String,
    pub criticality: String,
    pub origin: String,
}

impl From<TopologyEdgeSummary> for MobileTopologyEdge {
    fn from(value: TopologyEdgeSummary) -> Self {
        Self {
            id: value.id,
            source_asset_id: value.source_asset_id,
            target_asset_id: value.target_asset_id,
            relationship_type: value.relationship_type,
            criticality: value.criticality,
            origin: value.origin,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct MobileAlertRule {
    pub id: String,
    pub name: String,
    pub status: String,
    pub kind: String,
    pub severity: String,
    pub target_scope: String,
    pub updated_unix: i64,
}

impl From<AlertRuleSummary> for MobileAlertRule {
    fn from(value: AlertRuleSummary) -> Self {
        Self {
            id: value.id,
            name: value.name,
            status: value.status,
            kind: value.kind,
            severity: value.severity,
            target_scope: value.target_scope,
            updated_unix: value.updated_unix,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct MobileAlertSilence {
    pub id: String,
    pub matchers: HashMap<String, String>,
    pub reason: Option<String>,
    pub created_by: String,
    pub starts_unix: i64,
    pub ends_unix: i64,
}

impl From<AlertSilenceSummary> for MobileAlertSilence {
    fn from(value: AlertSilenceSummary) -> Self {
        Self {
            id: value.id,
            matchers: value.matchers.into_iter().collect(),
            reason: value.reason,
            created_by: value.created_by,
            starts_unix: value.starts_unix,
            ends_unix: value.ends_unix,
        }
    }
}

#[derive(Clone, PartialEq, Eq, uniffi::Record)]
pub struct MobileWebhook {
    pub id: String,
    pub name: String,
    pub url: String,
    pub events: Vec<String>,
    pub enabled: bool,
    pub created_by: String,
    pub last_triggered_unix: Option<i64>,
}

/// The address often holds a secret, so logs get only the ID.
impl fmt::Debug for MobileWebhook {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MobileWebhook")
            .field("id", &self.id)
            .field("url", &"[REDACTED]")
            .field("enabled", &self.enabled)
            .finish_non_exhaustive()
    }
}

impl From<WebhookSummary> for MobileWebhook {
    fn from(value: WebhookSummary) -> Self {
        Self {
            id: value.id,
            name: value.name,
            url: value.url,
            events: value.events,
            enabled: value.enabled,
            created_by: value.created_by,
            last_triggered_unix: value.last_triggered_unix,
        }
    }
}
