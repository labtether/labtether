//! Additional UniFFI record types mirroring `labtether_client_core::endpoints` DTOs.

use std::collections::HashMap;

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

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct MobileWebhook {
    pub id: String,
    pub name: String,
    pub url: String,
    pub events: Vec<String>,
    pub enabled: bool,
    pub created_by: String,
    pub last_triggered_unix: Option<i64>,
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

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, HashMap};

    use labtether_client_core::endpoints::{
        AlertRuleSummary, AlertSilenceSummary, TopologyEdgeSummary, WebhookSummary,
    };

    use super::{MobileAlertRule, MobileAlertSilence, MobileTopologyEdge, MobileWebhook};

    /// Risk: dropping or swapping fields across FFI `From` conversions corrupts topology,
    /// alerting, and webhook records shown in the iOS app.
    #[test]
    fn from_conversions_preserve_all_fields() {
        let edge = MobileTopologyEdge::from(TopologyEdgeSummary {
            id: "edge-1".to_owned(),
            source_asset_id: "node-01".to_owned(),
            target_asset_id: "node-02".to_owned(),
            relationship_type: "hosts".to_owned(),
            criticality: "high".to_owned(),
            origin: "manual".to_owned(),
        });
        assert_eq!(edge.id, "edge-1");
        assert_eq!(edge.source_asset_id, "node-01");
        assert_eq!(edge.target_asset_id, "node-02");
        assert_eq!(edge.relationship_type, "hosts");
        assert_eq!(edge.criticality, "high");
        assert_eq!(edge.origin, "manual");

        let rule = MobileAlertRule::from(AlertRuleSummary {
            id: "rule-1".to_owned(),
            name: "High CPU".to_owned(),
            status: "enabled".to_owned(),
            kind: "threshold".to_owned(),
            severity: "warning".to_owned(),
            target_scope: "fleet".to_owned(),
            updated_unix: 1_700_000_006,
        });
        assert_eq!(rule.id, "rule-1");
        assert_eq!(rule.name, "High CPU");
        assert_eq!(rule.status, "enabled");
        assert_eq!(rule.kind, "threshold");
        assert_eq!(rule.severity, "warning");
        assert_eq!(rule.target_scope, "fleet");
        assert_eq!(rule.updated_unix, 1_700_000_006);

        let matchers = BTreeMap::from([
            ("asset_id".to_owned(), "node-01".to_owned()),
            ("severity".to_owned(), "warning".to_owned()),
        ]);
        let silence = MobileAlertSilence::from(AlertSilenceSummary {
            id: "sil-1".to_owned(),
            matchers,
            reason: Some("maintenance".to_owned()),
            created_by: "demo-user".to_owned(),
            starts_unix: 1_700_000_000,
            ends_unix: 1_700_003_600,
        });
        assert_eq!(silence.id, "sil-1");
        assert_eq!(
            silence.matchers,
            HashMap::from([
                ("asset_id".to_owned(), "node-01".to_owned()),
                ("severity".to_owned(), "warning".to_owned()),
            ])
        );
        assert_eq!(silence.reason.as_deref(), Some("maintenance"));
        assert_eq!(silence.created_by, "demo-user");
        assert_eq!(silence.starts_unix, 1_700_000_000);
        assert_eq!(silence.ends_unix, 1_700_003_600);

        let webhook = MobileWebhook::from(WebhookSummary {
            id: "wh-1".to_owned(),
            name: "Alert hook".to_owned(),
            url: "https://hooks.example.test/alerts".to_owned(),
            events: vec!["alert.firing".to_owned(), "alert.resolved".to_owned()],
            enabled: true,
            created_by: "demo-user".to_owned(),
            last_triggered_unix: Some(1_700_000_099),
        });
        assert_eq!(webhook.id, "wh-1");
        assert_eq!(webhook.name, "Alert hook");
        assert_eq!(webhook.url, "https://hooks.example.test/alerts");
        assert_eq!(
            webhook.events,
            vec!["alert.firing".to_owned(), "alert.resolved".to_owned()]
        );
        assert!(webhook.enabled);
        assert_eq!(webhook.created_by, "demo-user");
        assert_eq!(webhook.last_triggered_unix, Some(1_700_000_099));
    }
}
