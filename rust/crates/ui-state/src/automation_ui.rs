//! Actions, schedules, webhooks and health checks.
//!
//! Times and results are `None` when the Hub does not send them. Pages then leave them out.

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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActionItem {
    pub id: String,
    pub name: String,
    pub step_count: u32,
    /// Names of the devices it runs on.
    pub targets: Vec<String>,
    pub last_run_unix: Option<i64>,
    pub last_run_status: Option<RunStatus>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScheduleItem {
    pub id: String,
    pub name: String,
    pub cron: String,
    /// Name of the saved action it runs, or its command.
    pub job: Option<String>,
    pub targets: Vec<String>,
    pub enabled: bool,
    pub next_run_unix: Option<i64>,
    pub last_run_unix: Option<i64>,
    pub last_run_status: Option<RunStatus>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebhookItem {
    pub id: String,
    pub name: String,
    /// Often holds a secret. Pages show only its host.
    pub url: String,
    pub events: Vec<String>,
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HealthCheckItem {
    pub id: String,
    pub name: String,
    pub target: String,
    pub status: HealthStatus,
    pub last_checked_unix: Option<i64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AutomationUiState {
    pub actions: Vec<ActionItem>,
    pub webhooks: Vec<WebhookItem>,
    pub schedules: Vec<ScheduleItem>,
    pub health_checks: Vec<HealthCheckItem>,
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
}
