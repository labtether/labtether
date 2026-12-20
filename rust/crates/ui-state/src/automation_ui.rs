//! Pure automation and synthetic health state models (zero GPUI dependency).

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ActionRunStatus {
    #[default]
    Never,
    Queued,
    Running,
    Succeeded,
    Failed,
}

impl ActionRunStatus {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Never => "Never",
            Self::Queued => "Queued",
            Self::Running => "Running",
            Self::Succeeded => "Succeeded",
            Self::Failed => "Failed",
        }
    }

    pub const fn is_in_flight(self) -> bool {
        matches!(self, Self::Queued | Self::Running)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum DeliveryStatus {
    #[default]
    Never,
    Queued,
    Delivered,
    Failed,
}

impl DeliveryStatus {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Never => "Never",
            Self::Queued => "Queued",
            Self::Delivered => "Delivered",
            Self::Failed => "Failed",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HealthStatus {
    Healthy,
    Degraded,
    Down,
}

impl HealthStatus {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Healthy => "Healthy",
            Self::Degraded => "Degraded",
            Self::Down => "Down",
        }
    }

    pub const fn is_passing(self) -> bool {
        matches!(self, Self::Healthy)
    }

    const fn sort_rank(self) -> u8 {
        match self {
            Self::Down => 0,
            Self::Degraded => 1,
            Self::Healthy => 2,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScheduleKind {
    Cron(String),
    Interval(String),
}

impl ScheduleKind {
    pub const fn kind_label(&self) -> &'static str {
        match self {
            Self::Cron(_) => "Cron",
            Self::Interval(_) => "Interval",
        }
    }

    pub fn expression(&self) -> &str {
        match self {
            Self::Cron(expr) | Self::Interval(expr) => expr.as_str(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActionItem {
    pub id: String,
    pub name: String,
    pub target_scope: String,
    pub last_run_status: ActionRunStatus,
    pub last_run_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebhookItem {
    pub id: String,
    pub name: String,
    pub url: String,
    pub enabled: bool,
    pub last_delivery_status: DeliveryStatus,
    pub last_delivery_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScheduleItem {
    pub id: String,
    pub name: String,
    pub kind: ScheduleKind,
    pub target_scope: String,
    pub next_run_at: Option<String>,
    pub enabled: bool,
    pub last_run_status: ActionRunStatus,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HealthCheckItem {
    pub id: String,
    pub name: String,
    pub target: String,
    pub status: HealthStatus,
    pub latency_ms: Option<u32>,
    /// Uptime in basis points (0..=10_000, where 9_995 formats as "99.95%").
    pub uptime_bps: u16,
    pub last_checked_at: Option<String>,
}

impl HealthCheckItem {
    pub fn uptime_label(&self) -> String {
        let clamped = self.uptime_bps.min(10_000);
        format!("{}.{:02}%", clamped / 100, clamped % 100)
    }

    pub fn latency_label(&self) -> String {
        format_latency_ms(self.latency_ms)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HealthSummary {
    /// Count of checks with `HealthStatus::Healthy`.
    pub passing: usize,
    /// Count of checks with `HealthStatus::Degraded` or `HealthStatus::Down`.
    pub failing: usize,
    /// Rounded mean latency across checks that report `Some(latency_ms)`.
    pub avg_latency_ms: Option<u32>,
}

impl HealthSummary {
    pub fn avg_latency_label(self) -> String {
        format_latency_ms(self.avg_latency_ms)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AutomationUiEvent {
    RunAction { id: String },
    ToggleWebhook { id: String },
    TestWebhook { id: String },
    ToggleSchedule { id: String },
    RunScheduleNow { id: String },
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
        actions.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.id.cmp(&b.id)));
        self.actions = actions;
    }

    pub fn set_webhooks(&mut self, mut webhooks: Vec<WebhookItem>) {
        webhooks.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.id.cmp(&b.id)));
        self.webhooks = webhooks;
    }

    pub fn set_schedules(&mut self, mut schedules: Vec<ScheduleItem>) {
        schedules.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.id.cmp(&b.id)));
        self.schedules = schedules;
    }

    pub fn set_health_checks(&mut self, mut checks: Vec<HealthCheckItem>) {
        checks.sort_by(|a, b| {
            a.status
                .sort_rank()
                .cmp(&b.status.sort_rank())
                .then_with(|| a.name.cmp(&b.name))
                .then_with(|| a.id.cmp(&b.id))
        });
        self.health_checks = checks;
    }

    /// Applies a local toggle or queue transition and returns whether state changed.
    pub fn apply_event(&mut self, event: &AutomationUiEvent) -> bool {
        match event {
            AutomationUiEvent::RunAction { id } => self.queue_action_run(id),
            AutomationUiEvent::ToggleWebhook { id } => self.toggle_webhook(id),
            AutomationUiEvent::TestWebhook { id } => self.queue_webhook_test(id),
            AutomationUiEvent::ToggleSchedule { id } => self.toggle_schedule(id),
            AutomationUiEvent::RunScheduleNow { id } => self.queue_schedule_run(id),
        }
    }

    pub fn queue_action_run(&mut self, id: &str) -> bool {
        let Some(action) = self.actions.iter_mut().find(|item| item.id == id) else {
            return false;
        };
        if action.last_run_status.is_in_flight() {
            return false;
        }
        action.last_run_status = ActionRunStatus::Queued;
        true
    }

    pub fn toggle_webhook(&mut self, id: &str) -> bool {
        let Some(hook) = self.webhooks.iter_mut().find(|item| item.id == id) else {
            return false;
        };
        hook.enabled = !hook.enabled;
        true
    }

    pub fn queue_webhook_test(&mut self, id: &str) -> bool {
        let Some(hook) = self.webhooks.iter_mut().find(|item| item.id == id) else {
            return false;
        };
        if hook.last_delivery_status == DeliveryStatus::Queued {
            return false;
        }
        hook.last_delivery_status = DeliveryStatus::Queued;
        true
    }

    pub fn toggle_schedule(&mut self, id: &str) -> bool {
        let Some(schedule) = self.schedules.iter_mut().find(|item| item.id == id) else {
            return false;
        };
        schedule.enabled = !schedule.enabled;
        true
    }

    pub fn queue_schedule_run(&mut self, id: &str) -> bool {
        let Some(schedule) = self.schedules.iter_mut().find(|item| item.id == id) else {
            return false;
        };
        if schedule.last_run_status.is_in_flight() {
            return false;
        }
        schedule.last_run_status = ActionRunStatus::Queued;
        true
    }

    /// Computes passing, failing, and mean reported latency across all health checks.
    pub fn health_summary(&self) -> HealthSummary {
        let mut passing = 0usize;
        let mut failing = 0usize;
        let mut latency_sum = 0u64;
        let mut latency_count = 0u64;

        for check in &self.health_checks {
            if check.status.is_passing() {
                passing += 1;
            } else {
                failing += 1;
            }
            if let Some(ms) = check.latency_ms {
                latency_sum = latency_sum.saturating_add(u64::from(ms));
                latency_count += 1;
            }
        }

        let avg_latency_ms = latency_sum
            .saturating_add(latency_count / 2)
            .checked_div(latency_count)
            .map(|rounded| u32::try_from(rounded).unwrap_or(u32::MAX));

        HealthSummary {
            passing,
            failing,
            avg_latency_ms,
        }
    }
}

fn format_latency_ms(latency_ms: Option<u32>) -> String {
    match latency_ms {
        Some(ms) => format!("{ms} ms"),
        None => "N/A".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::{
        ActionItem, ActionRunStatus, AutomationUiEvent, AutomationUiState, DeliveryStatus,
        HealthCheckItem, HealthStatus, HealthSummary, ScheduleItem, ScheduleKind, WebhookItem,
    };

    fn action(id: &str, name: &str, status: ActionRunStatus) -> ActionItem {
        ActionItem {
            id: id.to_owned(),
            name: name.to_owned(),
            target_scope: "nas01".to_owned(),
            last_run_status: status,
            last_run_at: Some("2026-12-21 02:15 UTC".to_owned()),
        }
    }

    fn webhook(id: &str, name: &str, enabled: bool, status: DeliveryStatus) -> WebhookItem {
        WebhookItem {
            id: id.to_owned(),
            name: name.to_owned(),
            url: "https://hooks.example.test/lab".to_owned(),
            enabled,
            last_delivery_status: status,
            last_delivery_at: None,
        }
    }

    fn schedule(
        id: &str,
        name: &str,
        kind: ScheduleKind,
        enabled: bool,
        status: ActionRunStatus,
    ) -> ScheduleItem {
        ScheduleItem {
            id: id.to_owned(),
            name: name.to_owned(),
            kind,
            target_scope: "All nodes".to_owned(),
            next_run_at: Some("2026-12-22 03:00 UTC".to_owned()),
            enabled,
            last_run_status: status,
        }
    }

    fn health_check(
        id: &str,
        name: &str,
        status: HealthStatus,
        latency_ms: Option<u32>,
        uptime_bps: u16,
    ) -> HealthCheckItem {
        HealthCheckItem {
            id: id.to_owned(),
            name: name.to_owned(),
            target: "hub.example.test".to_owned(),
            status,
            latency_ms,
            uptime_bps,
            last_checked_at: Some("2026-12-21 03:00 UTC".to_owned()),
        }
    }

    /// Risk: re-queuing an already running action overwrites active execution status or panics
    /// on stale action IDs after refresh.
    #[test]
    fn action_run_event_queues_idle_actions_and_preserves_in_flight_status() {
        let mut state = AutomationUiState::default();
        state.set_actions(vec![
            action("a1", "Scrub pool", ActionRunStatus::Succeeded),
            action("a2", "Restart agent", ActionRunStatus::Running),
        ]);

        assert!(state.apply_event(&AutomationUiEvent::RunAction { id: "a1".into() }));
        assert_eq!(state.actions[1].last_run_status, ActionRunStatus::Queued);

        assert!(!state.apply_event(&AutomationUiEvent::RunAction { id: "a1".into() }));
        assert!(!state.apply_event(&AutomationUiEvent::RunAction { id: "a2".into() }));
        assert_eq!(state.actions[0].last_run_status, ActionRunStatus::Running);
        assert!(!state.apply_event(&AutomationUiEvent::RunAction {
            id: "missing".into()
        }));
    }

    /// Risk: toggling a webhook fails to flip delivery state or blocks users from sending a
    /// test request to a disabled endpoint before re-enabling it.
    #[test]
    fn webhook_events_toggle_and_queue_test_including_when_disabled() {
        let mut state = AutomationUiState::default();
        state.set_webhooks(vec![webhook(
            "w1",
            "Lab alerts",
            true,
            DeliveryStatus::Delivered,
        )]);

        assert!(state.apply_event(&AutomationUiEvent::ToggleWebhook { id: "w1".into() }));
        assert!(!state.webhooks[0].enabled);

        assert!(state.apply_event(&AutomationUiEvent::TestWebhook { id: "w1".into() }));
        assert_eq!(
            state.webhooks[0].last_delivery_status,
            DeliveryStatus::Queued
        );
        assert!(!state.apply_event(&AutomationUiEvent::TestWebhook { id: "w1".into() }));
        assert!(!state.apply_event(&AutomationUiEvent::ToggleWebhook {
            id: "missing".into()
        }));
    }

    /// Risk: schedule Run Now events clobber an active run or fail to toggle schedule state.
    #[test]
    fn schedule_events_toggle_enabled_and_queue_run_now_safely() {
        let mut state = AutomationUiState::default();
        state.set_schedules(vec![
            schedule(
                "s1",
                "Nightly backup",
                ScheduleKind::Cron("0 3 * * *".to_owned()),
                true,
                ActionRunStatus::Failed,
            ),
            schedule(
                "s2",
                "Disk check",
                ScheduleKind::Interval("Every 15m".to_owned()),
                false,
                ActionRunStatus::Running,
            ),
        ]);

        assert!(state.apply_event(&AutomationUiEvent::ToggleSchedule { id: "s1".into() }));
        assert!(!state.schedules[1].enabled);

        assert!(state.apply_event(&AutomationUiEvent::RunScheduleNow { id: "s1".into() }));
        assert_eq!(state.schedules[1].last_run_status, ActionRunStatus::Queued);
        assert!(!state.apply_event(&AutomationUiEvent::RunScheduleNow { id: "s2".into() }));
        assert_eq!(state.schedules[0].last_run_status, ActionRunStatus::Running);
        assert!(!state.apply_event(&AutomationUiEvent::RunScheduleNow {
            id: "missing".into()
        }));
    }

    /// Risk: counting degraded checks as passing, dropping checks from totals, or treating
    /// missing latency as 0 ms misleads Health dashboard metrics.
    #[test]
    fn health_summary_aggregates_passing_failing_and_reported_latency_average() {
        let empty = AutomationUiState::default();
        assert_eq!(
            empty.health_summary(),
            HealthSummary {
                passing: 0,
                failing: 0,
                avg_latency_ms: None,
            }
        );
        assert_eq!(empty.health_summary().avg_latency_label(), "N/A");

        let mut state = AutomationUiState::default();
        state.set_health_checks(vec![
            health_check("h1", "Hub HTTPS", HealthStatus::Healthy, Some(10), 10_000),
            health_check("h2", "DNS check", HealthStatus::Degraded, Some(21), 9_850),
            health_check("h3", "VPN peer", HealthStatus::Down, None, 9_125),
        ]);

        let summary = state.health_summary();
        assert_eq!(
            summary,
            HealthSummary {
                passing: 1,
                failing: 2,
                avg_latency_ms: Some(16),
            }
        );
        assert_eq!(summary.passing + summary.failing, state.health_checks.len());
        assert_eq!(summary.avg_latency_label(), "16 ms");
    }

    /// Risk: unsorted automation lists jump between refreshes and bury failing health checks
    /// below healthy rows.
    #[test]
    fn setters_sort_deterministically_and_rank_failing_checks_first() {
        let mut state = AutomationUiState::default();
        state.set_actions(vec![
            action("b", "Scrub", ActionRunStatus::Never),
            action("a", "Backup", ActionRunStatus::Succeeded),
        ]);
        state.set_webhooks(vec![
            webhook("b", "Secondary", false, DeliveryStatus::Never),
            webhook("a", "Primary", true, DeliveryStatus::Delivered),
        ]);
        state.set_schedules(vec![
            schedule(
                "b",
                "Weekly",
                ScheduleKind::Cron("0 4 * * 0".to_owned()),
                true,
                ActionRunStatus::Never,
            ),
            schedule(
                "a",
                "Daily",
                ScheduleKind::Cron("0 3 * * *".to_owned()),
                true,
                ActionRunStatus::Succeeded,
            ),
        ]);
        state.set_health_checks(vec![
            health_check("h3", "API", HealthStatus::Healthy, Some(12), 10_000),
            health_check("h2", "Relay", HealthStatus::Degraded, Some(80), 9_900),
            health_check("h1", "Gateway", HealthStatus::Down, None, 8_500),
        ]);

        assert_eq!(state.actions[0].name, "Backup");
        assert_eq!(state.webhooks[0].name, "Primary");
        assert_eq!(state.schedules[0].name, "Daily");
        let order: Vec<&str> = state
            .health_checks
            .iter()
            .map(|check| check.name.as_str())
            .collect();
        assert_eq!(order, vec!["Gateway", "Relay", "API"]);
    }

    /// Risk: out-of-range basis points display impossible uptime percentages above 100.00%.
    #[test]
    fn health_check_labels_clamp_uptime_and_format_missing_latency() {
        let over = health_check("h1", "API", HealthStatus::Healthy, None, 12_500);
        let typical = health_check("h2", "DNS", HealthStatus::Healthy, Some(4), 9_995);
        assert_eq!(over.uptime_label(), "100.00%");
        assert_eq!(over.latency_label(), "N/A");
        assert_eq!(typical.uptime_label(), "99.95%");
        assert_eq!(typical.latency_label(), "4 ms");
    }
}
