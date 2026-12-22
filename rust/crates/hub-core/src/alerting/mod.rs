//! Alert rules, silences, stateful evaluation, incidents, and notification intents.

mod engine;
mod firing;
mod open_incidents;
#[cfg(test)]
mod tests;
mod validation;

use std::fmt;

use serde::{Deserialize, Serialize};
use thiserror::Error;

pub use engine::AlertingEngine;
pub use firing::{MEASUREMENTS, Standing, is_rule_summary, measurement_word};
pub use open_incidents::Breach;

#[derive(Debug, Error, PartialEq, Eq)]
pub enum AlertingError {
    #[error("invalid alert rule: {0}")]
    InvalidRule(String),
    #[error("invalid alert silence: {0}")]
    InvalidSilence(String),
    #[error("invalid metric sample: {0}")]
    InvalidSample(String),
    #[error("invalid incident note: {0}")]
    InvalidNote(String),
    #[error("alert rule not found: {0}")]
    RuleNotFound(String),
    #[error("alert silence not found: {0}")]
    SilenceNotFound(String),
    #[error("incident not found: {0}")]
    IncidentNotFound(String),
    #[error("duplicate alert rule id: {0}")]
    DuplicateRule(String),
    #[error("duplicate alert silence id: {0}")]
    DuplicateSilence(String),
    #[error("cannot move incident from {from} to {to}")]
    InvalidTransition {
        from: IncidentState,
        to: IncidentState,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Info,
    Warning,
    Critical,
}

impl Severity {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Info => "info",
            Self::Warning => "warning",
            Self::Critical => "critical",
        }
    }
}

impl fmt::Display for Severity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Comparator {
    Gt,
    Gte,
    Lt,
    Lte,
    Eq,
}

impl Comparator {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Gt => "gt",
            Self::Gte => "gte",
            Self::Lt => "lt",
            Self::Lte => "lte",
            Self::Eq => "eq",
        }
    }

    pub const fn symbol(self) -> &'static str {
        match self {
            Self::Gt => ">",
            Self::Gte => ">=",
            Self::Lt => "<",
            Self::Lte => "<=",
            Self::Eq => "==",
        }
    }

    /// Evaluates `value <op> threshold`, returning `false` for non-finite inputs.
    pub fn matches(self, value: f64, threshold: f64) -> bool {
        if !value.is_finite() || !threshold.is_finite() {
            return false;
        }
        match self {
            Self::Gt => value > threshold,
            Self::Gte => value >= threshold,
            Self::Lt => value < threshold,
            Self::Lte => value <= threshold,
            Self::Eq => value == threshold,
        }
    }
}

impl fmt::Display for Comparator {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IncidentState {
    Open,
    Acknowledged,
    Resolved,
}

impl IncidentState {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Acknowledged => "acknowledged",
            Self::Resolved => "resolved",
        }
    }
}

impl fmt::Display for IncidentState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NotificationEventKind {
    Fired,
    Resolved,
}

impl NotificationEventKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Fired => "fired",
            Self::Resolved => "resolved",
        }
    }
}

impl fmt::Display for NotificationEventKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AlertRule {
    pub id: String,
    pub name: String,
    pub metric: String,
    pub comparator: Comparator,
    pub threshold: f64,
    pub for_secs: u64,
    pub severity: Severity,
    pub scope_asset_id: Option<String>,
    pub enabled: bool,
    pub created_unix: i64,
    pub updated_unix: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlertSilence {
    pub id: String,
    pub asset_id: Option<String>,
    pub rule_id: Option<String>,
    pub reason: String,
    pub starts_unix: i64,
    pub ends_unix: i64,
    pub created_by: String,
    pub cancelled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Incident {
    pub id: String,
    pub rule_id: String,
    pub asset_id: String,
    pub severity: Severity,
    pub state: IncidentState,
    pub title: String,
    pub summary: String,
    pub opened_unix: i64,
    pub acknowledged_unix: Option<i64>,
    pub resolved_unix: Option<i64>,
    pub silenced: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IncidentNote {
    pub id: i64,
    pub incident_id: String,
    pub author: String,
    pub body: String,
    pub created_unix: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MetricSample {
    pub asset_id: String,
    pub metric: String,
    pub value: f64,
    pub timestamp_unix: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotificationIntent {
    pub incident_id: String,
    pub rule_id: String,
    pub asset_id: String,
    pub severity: Severity,
    pub event: NotificationEventKind,
    pub title: String,
    pub summary: String,
    pub occurred_unix: i64,
}
