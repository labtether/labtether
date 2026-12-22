//! Incidents: alerts that belong together, what people did about them, and their review.
//!
//! Field names follow LabTether 2.0 where it had the field. The Hub serializes these types.

use http::Method;
use serde::{Deserialize, Serialize};

use crate::endpoints::validate_path_segment;
use crate::{ClientError, HubClient};

/// An incident from `GET /api/v2/incidents`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct IncidentRecord {
    pub id: String,
    pub title: String,
    pub summary: String,
    /// `open` while nobody has taken it, `investigating` or `resolved`.
    pub status: String,
    /// `low`, `medium`, `high` or `critical`.
    pub severity: String,
    /// `alert_auto` when the Hub opened it, `manual` when a person did.
    pub source: String,
    pub device_ids: Vec<String>,
    /// How many of its alerts go on.
    pub active_alerts: usize,
    /// Who takes care of it. Empty for nobody.
    pub assignee: String,
    /// Whether that is the person who asks.
    pub assigned_to_me: bool,
    pub created_by: String,
    pub opened_unix: i64,
    pub updated_unix: i64,
    pub resolved_unix: Option<i64>,
    /// `opened_unix` as in LabTether 2.0, for the CLI.
    pub opened_at: String,
    pub revision: i64,
}

/// The answer of `GET /api/v2/incidents`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct IncidentList {
    pub incidents: Vec<IncidentRecord>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct IncidentAlert {
    pub asset_id: String,
    pub asset_name: String,
    pub summary: String,
    pub severity: String,
    pub started_unix: i64,
    pub resolved_unix: Option<i64>,
}

/// One line of the timeline.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct IncidentEvent {
    pub unix: i64,
    /// `alert_opened`, `alert_resolved`, `audit`, `note`, or what happened to the incident:
    /// `opened`, `taken`, `released`, `resolved`, `reopened`, `changed`, `reviewed`.
    pub kind: String,
    /// Empty for the Hub itself.
    pub actor: String,
    /// The note, the alert, or the detail of the audit entry.
    pub text: String,
    /// The device of an alert, or the target of the audit entry.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub target: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub target_name: String,
    /// The event name of an audit entry, such as `power.reboot`.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub event: String,
    /// The outcome of an audit entry, in the words of the audit log.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub outcome: String,
}

/// All of one incident, from `GET /api/v2/incidents/{id}`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct IncidentDetails {
    #[serde(flatten)]
    pub incident: IncidentRecord,
    pub root_cause: String,
    pub action_items: Vec<String>,
    pub lessons_learned: String,
    pub alerts: Vec<IncidentAlert>,
    /// Oldest first.
    pub timeline: Vec<IncidentEvent>,
    /// Whether the timeline leaves out older entries.
    pub timeline_cut: bool,
}

/// An incident that a person opens.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct NewIncident {
    pub title: String,
    pub summary: String,
    pub severity: String,
    pub device_ids: Vec<String>,
}

/// A change to an incident. Fields that are left out stay as they are.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct IncidentEdit {
    /// The revision that the person saw. The Hub answers `409` with the code
    /// `incident_changed` when somebody was faster.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revision: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub severity: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub device_ids: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    /// `true` to take care of it, `false` to give it back.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub assigned_to_me: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub root_cause: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub action_items: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lessons_learned: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct IncidentNote {
    pub text: String,
}

pub const INCIDENTS_PATH: &str = "api/v2/incidents";

/// Where the details of an incident are read.
pub fn incident_path(id: &str) -> Result<String, ClientError> {
    let id = validate_path_segment(id, "incident id")?;
    Ok(format!("{INCIDENTS_PATH}/{id}"))
}

impl HubClient {
    pub async fn add_incident(&self, new: &NewIncident) -> Result<IncidentDetails, ClientError> {
        self.send_json(Method::POST, INCIDENTS_PATH, Some(new))
            .await
    }

    pub async fn change_incident(
        &self,
        id: &str,
        edit: &IncidentEdit,
    ) -> Result<IncidentDetails, ClientError> {
        self.send_json(Method::PATCH, &incident_path(id)?, Some(edit))
            .await
    }

    pub async fn add_incident_note(
        &self,
        id: &str,
        text: &str,
    ) -> Result<IncidentDetails, ClientError> {
        let note = IncidentNote {
            text: text.to_owned(),
        };
        let path = format!("{}/notes", incident_path(id)?);
        self.send_json(Method::POST, &path, Some(&note)).await
    }
}
