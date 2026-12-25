//! Actions, schedules, webhooks and health checks.
//!
//! Times and results are `None` when the Hub does not send them. Pages then leave them out.

use std::collections::HashMap;
use std::fmt;

use labtether_client_core::record_edits::StepRecord;

use crate::alert_rules::AlertRuleItem;
use crate::status::HealthStatus;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunStatus {
    Queued,
    Running,
    Succeeded,
    Failed,
}

impl RunStatus {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "queued" | "pending" => Some(Self::Queued),
            "running" | "in_progress" => Some(Self::Running),
            "succeeded" | "success" | "ok" | "completed" | "passed" => Some(Self::Succeeded),
            "failed" | "error" | "cancelled" | "canceled" | "timeout" | "timed_out" => {
                Some(Self::Failed)
            }
            _ => None,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Queued => "Queued",
            Self::Running => "Running",
            Self::Succeeded => "Ran",
            Self::Failed => "Failed",
        }
    }
}

/// One step of a run, on one device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunStep {
    pub name: String,
    pub target: String,
    /// `None` for a step that did not run.
    pub status: Option<RunStatus>,
    /// What the device printed.
    pub output: String,
    pub error: Option<String>,
}

/// How the last run that was started in this app went.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunReport {
    pub status: RunStatus,
    pub at_unix: i64,
    pub steps: Vec<RunStep>,
}

impl RunReport {
    /// Why it failed: the reason of the first step that did.
    pub fn failure(&self) -> Option<String> {
        let step = self
            .steps
            .iter()
            .find(|step| step.status == Some(RunStatus::Failed))?;
        step.error
            .clone()
            .or_else(|| Some(format!("{} failed on {}.", step.name, step.target)))
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ActionItem {
    pub id: String,
    pub name: String,
    pub description: String,
    pub steps: Vec<StepRecord>,
    pub step_count: u32,
    /// Names of the devices and groups it runs on.
    pub targets: Vec<String>,
    pub last_run_unix: Option<i64>,
    pub last_run_status: Option<RunStatus>,
    pub last_error: Option<String>,
    /// Goes back to the Hub with a change.
    pub version: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScheduleItem {
    pub id: String,
    pub name: String,
    pub cron: String,
    /// Name of the saved action it runs, or its command.
    pub job: Option<String>,
    pub action_id: Option<String>,
    pub command: String,
    /// Names of the devices and groups it runs on.
    pub targets: Vec<String>,
    pub target_ids: Vec<String>,
    pub enabled: bool,
    pub next_run_unix: Option<i64>,
    pub last_run_unix: Option<i64>,
    pub last_run_status: Option<RunStatus>,
    pub last_error: Option<String>,
    /// Goes back to the Hub with a change.
    pub version: String,
}

/// The last time a webhook was sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeliveryItem {
    pub ok: bool,
    pub error: Option<String>,
    pub sent_unix: i64,
}

#[derive(Clone, Default, PartialEq, Eq)]
pub struct WebhookItem {
    pub id: String,
    pub name: String,
    /// Often holds a secret. Pages show only its host.
    pub url: String,
    pub events: Vec<String>,
    pub enabled: bool,
    pub last_delivery: Option<DeliveryItem>,
    /// Goes back to the Hub with a change.
    pub version: String,
}

impl fmt::Debug for WebhookItem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WebhookItem")
            .field("id", &self.id)
            .field("url", &"[REDACTED]")
            .field("enabled", &self.enabled)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HealthCheckItem {
    pub id: String,
    pub name: String,
    pub target: String,
    /// Opens a TCP port instead of a web page.
    pub is_tcp: bool,
    pub interval_seconds: u32,
    pub enabled: bool,
    pub status: HealthStatus,
    pub last_checked_unix: Option<i64>,
    pub latency_ms: Option<i64>,
    pub last_error: Option<String>,
    /// Goes back to the Hub with a change.
    pub version: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AutomationUiState {
    pub actions: Vec<ActionItem>,
    pub webhooks: Vec<WebhookItem>,
    pub schedules: Vec<ScheduleItem>,
    pub health_checks: Vec<HealthCheckItem>,
    pub alert_rules: Vec<AlertRuleItem>,
    /// Whether the Alerts page shows its rules beside the list.
    pub show_alert_rules: bool,
    pub selected_action_id: Option<String>,
    pub selected_schedule_id: Option<String>,
    /// Runs started in this app, by the ID of the action or schedule.
    pub reports: HashMap<String, RunReport>,
}

impl AutomationUiState {
    pub fn set_actions(&mut self, mut actions: Vec<ActionItem>) {
        actions.sort_by(|a, b| (&a.name, &a.id).cmp(&(&b.name, &b.id)));
        self.actions = actions;
    }

    pub fn set_webhooks(&mut self, mut webhooks: Vec<WebhookItem>) {
        webhooks.sort_by(|a, b| (&a.name, &a.id).cmp(&(&b.name, &b.id)));
        self.webhooks = webhooks;
    }

    /// Next to run first. Schedules that are off go last.
    pub fn set_schedules(&mut self, mut schedules: Vec<ScheduleItem>) {
        schedules.sort_by(|a, b| {
            let next = |item: &ScheduleItem| item.next_run_unix.unwrap_or(i64::MAX);
            (!a.enabled, next(a), &a.name, &a.id).cmp(&(!b.enabled, next(b), &b.name, &b.id))
        });
        self.schedules = schedules;
    }

    /// Problems first, then by name.
    pub fn set_health_checks(&mut self, mut checks: Vec<HealthCheckItem>) {
        checks.sort_by(|a, b| (a.status, &a.name, &a.id).cmp(&(b.status, &b.name, &b.id)));
        self.health_checks = checks;
    }

    pub fn set_alert_rules(&mut self, mut rules: Vec<AlertRuleItem>) {
        rules.sort_by(|a, b| (&a.name, &a.id).cmp(&(&b.name, &b.id)));
        self.alert_rules = rules;
    }
}
