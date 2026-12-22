//! Incidents: alerts that belong together, what people did about them, and what they wrote down
//! afterwards.
//!
//! `rules` says when the Hub opens, extends and closes one. Everything else is up to a person.

mod relations;
mod rules;

use serde::{Deserialize, Serialize};

pub use relations::Relations;
pub use rules::{ChangedIncident, CurrentAlert, RuleChange, follow_alerts};

/// The oldest alerts that are over make room when an incident has more than this.
pub const MAX_ALERTS: usize = 200;
/// Notes and changes that one incident keeps.
pub const MAX_LOG: usize = 1_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IncidentStatus {
    /// Nobody has taken it.
    Open,
    /// Its owner looks into it.
    Investigating,
    Resolved,
}

impl IncidentStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Investigating => "investigating",
            Self::Resolved => "resolved",
        }
    }

    /// Reads what a client sent.
    pub fn parse(text: &str) -> Option<Self> {
        match text.trim() {
            "open" => Some(Self::Open),
            "investigating" => Some(Self::Investigating),
            "resolved" => Some(Self::Resolved),
            _ => None,
        }
    }
}

/// Lowest first, so that the worst alert decides.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Low,
    Medium,
    High,
    Critical,
}

impl Severity {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::Critical => "critical",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text.trim() {
            "low" => Some(Self::Low),
            "medium" => Some(Self::Medium),
            "high" => Some(Self::High),
            "critical" => Some(Self::Critical),
            _ => None,
        }
    }
}

/// Who opened an incident.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    Alerts,
    Person,
}

/// An alert of an incident. The device and the start tell it from every other alert.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkedAlert {
    pub asset_id: String,
    pub asset_name: String,
    pub summary: String,
    pub severity: Severity,
    pub started_unix: i64,
    pub resolved_unix: Option<i64>,
}

/// Something that happened to the incident itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LogKind {
    Opened,
    Taken,
    Released,
    Resolved,
    Reopened,
    /// Title, description, severity or devices.
    Changed,
    Note,
    /// Cause, follow-ups or lessons.
    Reviewed,
}

impl LogKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Opened => "opened",
            Self::Taken => "taken",
            Self::Released => "released",
            Self::Resolved => "resolved",
            Self::Reopened => "reopened",
            Self::Changed => "changed",
            Self::Note => "note",
            Self::Reviewed => "reviewed",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogEntry {
    pub unix: i64,
    pub kind: LogKind,
    /// Empty for the Hub itself.
    pub actor: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub text: String,
}

/// Written after an incident.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Review {
    pub root_cause: String,
    pub follow_ups: Vec<String>,
    pub lessons_learned: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Incident {
    pub id: String,
    pub title: String,
    /// The Hub keeps its own titles up to date and leaves the title of a person alone.
    pub hub_title: bool,
    pub summary: String,
    pub status: IncidentStatus,
    pub severity: Severity,
    pub source: Source,
    /// IDs of the devices, in the order in which they joined.
    pub devices: Vec<String>,
    /// Who takes care of it. Empty for nobody.
    pub owner: String,
    /// Empty for the Hub itself.
    pub created_by: String,
    pub opened_unix: i64,
    pub updated_unix: i64,
    pub resolved_unix: Option<i64>,
    /// Empty for the Hub itself.
    pub resolved_by: String,
    pub alerts: Vec<LinkedAlert>,
    pub log: Vec<LogEntry>,
    pub review: Review,
    /// Goes up with every change that a person makes, except for notes. A change that was made
    /// from an older revision is refused.
    pub revision: i64,
}

impl Incident {
    pub fn is_resolved(&self) -> bool {
        self.status == IncidentStatus::Resolved
    }

    pub fn has_device(&self, asset_id: &str) -> bool {
        self.devices.iter().any(|known| known == asset_id)
    }

    pub fn active_alerts(&self) -> usize {
        let active = |alert: &&LinkedAlert| alert.resolved_unix.is_none();
        self.alerts.iter().filter(active).count()
    }

    /// Adds to the log. The oldest entries make room, but never the first.
    pub fn log(&mut self, unix: i64, kind: LogKind, actor: &str, text: impl Into<String>) {
        if self.log.len() >= MAX_LOG {
            self.log.remove(1);
        }
        self.log.push(LogEntry {
            unix,
            kind,
            actor: actor.to_owned(),
            text: text.into(),
        });
        self.updated_unix = unix;
    }

    /// `actor` takes care of it from now on.
    pub fn take(&mut self, now: i64, actor: &str) {
        self.status = IncidentStatus::Investigating;
        actor.clone_into(&mut self.owner);
        self.log(now, LogKind::Taken, actor, "");
    }

    pub fn release(&mut self, now: i64, actor: &str) {
        self.status = IncidentStatus::Open;
        self.owner.clear();
        self.log(now, LogKind::Released, actor, "");
    }

    pub fn resolve(&mut self, now: i64, actor: &str) {
        self.status = IncidentStatus::Resolved;
        self.resolved_unix = Some(now);
        actor.clone_into(&mut self.resolved_by);
        self.log(now, LogKind::Resolved, actor, "");
    }

    /// Opens a resolved incident again. A person who does this takes it if nobody had it, or the
    /// Hub would close it again at once.
    pub fn reopen(&mut self, now: i64, actor: &str) {
        if self.owner.is_empty() {
            actor.clone_into(&mut self.owner);
        }
        self.status = if self.owner.is_empty() {
            IncidentStatus::Open
        } else {
            IncidentStatus::Investigating
        };
        self.resolved_unix = None;
        self.resolved_by.clear();
        self.log(now, LogKind::Reopened, actor, "");
    }
}

#[cfg(test)]
mod tests;
