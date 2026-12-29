//! Adding, changing and deleting what a person keeps on the Hub: saved actions, schedules,
//! webhooks, services, health checks, alert rules and links between devices.
//!
//! Every draft serves for both: a new record names all fields, and a change names the version
//! that the person saw and only the fields that they changed.

use std::fmt;

use http::Method;
use serde::{Deserialize, Serialize};

use crate::connections::ConnectionDraft;
use crate::consoles::ConsoleDraft;
use crate::endpoints::validate_path_segment;
use crate::{ClientError, HubClient};

/// One step of a saved action.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StepRecord {
    #[serde(default)]
    pub name: String,
    /// The ID of a device or a group.
    pub target: String,
    pub command: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct ActionDraft {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub steps: Option<Vec<StepRecord>>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct ScheduleDraft {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Five cron fields in UTC.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cron_expr: Option<String>,
    /// Empty when it runs a saved action.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    /// Empty when it runs a command.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub action_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub targets: Option<Vec<String>>,
}

/// Its `Debug` output redacts `url`, which often has a token in it.
#[derive(Clone, Default, PartialEq, Eq, Serialize)]
pub struct WebhookDraft {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub events: Option<Vec<String>>,
    /// Asks the Hub for a new secret. The answer holds it this once.
    pub make_secret: bool,
}

impl fmt::Debug for WebhookDraft {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WebhookDraft")
            .field("version", &self.version)
            .field("name", &self.name)
            .field("url", &self.url.as_ref().map(|_| "[REDACTED]"))
            .field("events", &self.events)
            .field("make_secret", &self.make_secret)
            .finish()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct ServiceDraft {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host_asset_id: Option<String>,
    /// Empty for a service without an address.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct HealthCheckDraft {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// `http` or `tcp`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub check_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub interval_seconds: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct AlertRuleDraft {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// `cpu_percent`, `memory_percent` or `disk_percent`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub metric: Option<String>,
    /// `gt` or `lt`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub comparator: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub threshold: Option<Percent>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub for_secs: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub severity: Option<String>,
    /// Empty for every device.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub asset_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
}

/// A link, read as "source relation target". Its ID stands for all three, so it needs no
/// version.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct LinkDraft {
    pub source_asset_id: String,
    pub target_asset_id: String,
    pub relationship_type: String,
}

/// A percentage from 0 to 100.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Percent(f64);

/// [`Percent::parse`] refuses what is not a number, and JSON has none.
impl Eq for Percent {}

impl Percent {
    /// Reads "90", "90 %" or "92.5".
    pub fn parse(typed: &str) -> Option<Self> {
        let number = typed.trim().trim_end_matches('%').trim_end();
        let value: f64 = number.replace(',', ".").parse().ok()?;
        (0.0..=100.0).contains(&value).then_some(Self(value))
    }

    pub const fn value(self) -> f64 {
        self.0
    }
}

impl fmt::Display for Percent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// An alert rule from `GET /api/v2/alerts/rules`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlertRuleRecord {
    pub id: String,
    pub name: String,
    pub metric: String,
    #[serde(default)]
    pub comparator: String,
    pub threshold: Percent,
    /// How long the limit must be passed before an alert opens.
    #[serde(default)]
    pub for_secs: u64,
    #[serde(default)]
    pub severity: String,
    /// `None` for every device.
    #[serde(default)]
    pub asset_id: Option<String>,
    #[serde(default)]
    pub enabled: bool,
    /// How many devices break the rule now.
    #[serde(default)]
    pub firing: usize,
    /// Stands for what a person can change. A change must name it.
    #[serde(default)]
    pub version: String,
}

/// What a person can add, change and delete.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordKind {
    Action,
    Schedule,
    Webhook,
    Service,
    HealthCheck,
    AlertRule,
    Link,
    Connection,
    Console,
}

impl RecordKind {
    const fn path(self) -> &'static str {
        match self {
            Self::Action => "actions",
            Self::Schedule => "schedules",
            Self::Webhook => "webhooks",
            Self::Service => "web-services",
            Self::HealthCheck => "synthetic-checks",
            Self::AlertRule => "alerts/rules",
            Self::Link => "topology/edges",
            Self::Connection => "connections",
            Self::Console => "consoles",
        }
    }
}

/// A new record, or a change of one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum RecordDraft {
    Action(ActionDraft),
    Schedule(ScheduleDraft),
    Webhook(WebhookDraft),
    Service(ServiceDraft),
    HealthCheck(HealthCheckDraft),
    AlertRule(AlertRuleDraft),
    Link(LinkDraft),
    Connection(ConnectionDraft),
    Console(ConsoleDraft),
}

impl RecordDraft {
    pub const fn kind(&self) -> RecordKind {
        match self {
            Self::Action(_) => RecordKind::Action,
            Self::Schedule(_) => RecordKind::Schedule,
            Self::Webhook(_) => RecordKind::Webhook,
            Self::Service(_) => RecordKind::Service,
            Self::HealthCheck(_) => RecordKind::HealthCheck,
            Self::AlertRule(_) => RecordKind::AlertRule,
            Self::Link(_) => RecordKind::Link,
            Self::Connection(_) => RecordKind::Connection,
            Self::Console(_) => RecordKind::Console,
        }
    }
}

/// What the Hub answers when it has saved a record.
#[derive(Clone, PartialEq, Eq, Deserialize)]
pub struct SavedRecord {
    pub id: String,
    /// The secret of a webhook, when the Hub made one for this request.
    #[serde(default)]
    pub secret: Option<String>,
}

impl fmt::Debug for SavedRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let secret = self.secret.as_ref().map(|_| "[REDACTED]");
        f.debug_struct("SavedRecord")
            .field("id", &self.id)
            .field("secret", &secret)
            .finish()
    }
}

impl HubClient {
    /// Adds a record, or changes the one with `id`. The Hub answers `409` with the code
    /// `changed` when somebody else was faster.
    pub async fn save_record(
        &self,
        id: Option<&str>,
        draft: &RecordDraft,
    ) -> Result<SavedRecord, ClientError> {
        let path = format!("api/v2/{}", draft.kind().path());
        let Some(id) = id else {
            return self.send_json(Method::POST, &path, Some(draft)).await;
        };
        let id = validate_path_segment(id, "id")?;
        self.send_json(Method::PATCH, &format!("{path}/{id}"), Some(draft))
            .await
    }

    pub async fn delete_record(&self, kind: RecordKind, id: &str) -> Result<(), ClientError> {
        self.remove(kind.path(), id).await
    }
}

#[cfg(test)]
mod tests {
    use super::{Percent, WebhookDraft};
    use crate::endpoints::WebhookSummary;

    /// Risk: a webhook in a log line gives its address away, which often has a token in it.
    #[test]
    fn a_webhook_in_a_log_line_shows_no_address() {
        let address = "https://chat.example.com/hooks/url-token";
        let draft = WebhookDraft {
            name: Some("Chat".to_owned()),
            url: Some(address.to_owned()),
            ..WebhookDraft::default()
        };
        let summary: WebhookSummary = serde_json::from_value(serde_json::json!({
            "id": "webhook-1", "name": "Chat", "url": address, "enabled": true,
        }))
        .expect("summary");
        for shown in [format!("{draft:?}"), format!("{summary:?}")] {
            assert!(shown.contains("Chat"), "{shown}");
            assert!(!shown.contains("url-token"), "{shown}");
        }
    }

    /// Risk: a limit typed as "90%" is refused, or one that is no percentage reaches the Hub.
    #[test]
    fn a_percentage_is_read_as_people_write_it() {
        let read = |typed| Percent::parse(typed).map(|percent| percent.to_string());
        assert_eq!(read(" 90 % ").as_deref(), Some("90"));
        assert_eq!(read("92,5").as_deref(), Some("92.5"));
        for wrong in ["", "101", "-1", "NaN", "inf", "high"] {
            assert_eq!(read(wrong), None, "{wrong}");
        }
    }
}
