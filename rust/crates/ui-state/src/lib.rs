//! Pure client state machines for the LabTether desktop app (zero GPUI dependency).

mod access;
mod admin_ui;
mod automation_ui;
mod infra;
mod modals;
mod notifications;
mod palette;
mod settings;

pub use access::{
    AccessState, AccessUiEvent, DEFAULT_LOG_MAX_ROWS, DEFAULT_TERMINAL_MAX_LINES, FileBreadcrumb,
    FileBrowserState, FileEntry, LogLevelFilter, LogRow, LogStreamState, RemoteProtocol,
    RemoteSessionSummary, RemoteViewState, TerminalBuffer, TerminalSessionSummary,
    format_byte_size, normalize_posix_path, safe_parent_path,
};
pub use admin_ui::{
    AdminUiEvent, AdminUiState, ApiKeyItem, AuditCounts, AuditLogItem, AuditOutcome,
    AuditOutcomeFilter, EnrollmentTokenItem, SecurityPosture, UserItem, UserRole,
};
pub use automation_ui::{
    ActionItem, ActionRunStatus, AutomationUiEvent, AutomationUiState, DeliveryStatus,
    HealthCheckItem, HealthStatus, HealthSummary, ScheduleItem, ScheduleKind, WebhookItem,
};
pub use infra::{
    ContainerAction, ContainerCounts, ContainerItem, GroupItem, InfraState, InfraUiEvent,
    ServiceItem, StatusCounts, TopologyEdgeItem, TopologyNodeItem,
};
pub use labtether_client_core::{AlertSummary, NodeSummary};
pub use modals::{
    ActiveModal, MAX_GROUP_NAME_CHARS, ModalState, ModalSubmission, ModalUiEvent, PowerActionKind,
    SILENCE_DURATION_PRESETS,
};
pub use notifications::{
    MAX_VISIBLE_TOASTS, NotificationState, NotificationUiEvent, ToastItem, ToastLevel,
};
pub use palette::{CommandPaletteState, PaletteEntry, PaletteTarget, PaletteUiEvent};
pub use settings::{SettingsDraft, validate_hub_url};

const MAX_RECONNECT_BACKOFF_SECS: u32 = 30;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Dashboard,
    Devices,
    Topology,
    Services,
    Containers,
    Terminal,
    Files,
    RemoteView,
    Logs,
    Alerts,
    Actions,
    Webhooks,
    Schedules,
    Groups,
    Health,
    Users,
    Security,
    AuditLog,
    Settings,
}

impl Page {
    pub const ALL: [Page; 19] = [
        Page::Dashboard,
        Page::Devices,
        Page::Topology,
        Page::Services,
        Page::Containers,
        Page::Terminal,
        Page::Files,
        Page::RemoteView,
        Page::Logs,
        Page::Alerts,
        Page::Actions,
        Page::Webhooks,
        Page::Schedules,
        Page::Groups,
        Page::Health,
        Page::Users,
        Page::Security,
        Page::AuditLog,
        Page::Settings,
    ];

    pub const fn title(self) -> &'static str {
        match self {
            Page::Dashboard => "Dashboard",
            Page::Devices => "Devices",
            Page::Topology => "Topology",
            Page::Services => "Services",
            Page::Containers => "Containers",
            Page::Terminal => "Terminal",
            Page::Files => "Files",
            Page::RemoteView => "Remote View",
            Page::Logs => "Logs",
            Page::Alerts => "Alerts",
            Page::Actions => "Actions",
            Page::Webhooks => "Webhooks",
            Page::Schedules => "Schedules",
            Page::Groups => "Groups",
            Page::Health => "Health",
            Page::Users => "Users",
            Page::Security => "Security",
            Page::AuditLog => "Audit Log",
            Page::Settings => "Settings",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnectionState {
    Disconnected,
    Connecting,
    Connected,
    Reconnecting {
        attempt: u32,
        delay_secs: u32,
        reason: String,
    },
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FleetCounts {
    pub total: usize,
    pub online: usize,
    pub degraded: usize,
    pub offline: usize,
    pub active_alerts: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesktopState {
    pub active_page: Page,
    pub connection: ConnectionState,
    pub nodes: Vec<NodeSummary>,
    pub alerts: Vec<AlertSummary>,
    pub show_acknowledged_alerts: bool,
    pub search_query: String,
    pub selected_asset_id: Option<String>,
    pub settings: SettingsDraft,
    pub infra: InfraState,
    pub access: AccessState,
    pub automation: AutomationUiState,
    pub admin: AdminUiState,
    pub palette: CommandPaletteState,
    pub modals: ModalState,
    pub notifications: NotificationState,
    pub last_error: Option<String>,
}

impl Default for DesktopState {
    fn default() -> Self {
        Self {
            active_page: Page::Dashboard,
            connection: ConnectionState::Disconnected,
            nodes: Vec::new(),
            alerts: Vec::new(),
            show_acknowledged_alerts: false,
            search_query: String::new(),
            selected_asset_id: None,
            settings: SettingsDraft::default(),
            infra: InfraState::default(),
            access: AccessState::default(),
            automation: AutomationUiState::default(),
            admin: AdminUiState::default(),
            palette: CommandPaletteState::default(),
            modals: ModalState::default(),
            notifications: NotificationState::default(),
            last_error: None,
        }
    }
}

impl DesktopState {
    pub fn select_page(&mut self, page: Page) {
        self.active_page = page;
    }

    pub fn begin_connect(&mut self) {
        self.connection = ConnectionState::Connecting;
    }

    pub fn mark_connected(&mut self) {
        self.connection = ConnectionState::Connected;
    }

    /// Transitions into capped exponential reconnect backoff (1, 2, 4, 8, 16, 30s).
    pub fn record_disconnect(&mut self, reason: impl Into<String>) {
        let next_attempt = match self.connection {
            ConnectionState::Reconnecting { attempt, .. } => attempt.saturating_add(1),
            _ => 1,
        };
        let shift = next_attempt.saturating_sub(1).min(5);
        let delay_secs = (1_u32 << shift).min(MAX_RECONNECT_BACKOFF_SECS);
        self.connection = ConnectionState::Reconnecting {
            attempt: next_attempt,
            delay_secs,
            reason: reason.into(),
        };
    }

    pub fn fleet_counts(&self) -> FleetCounts {
        let mut counts = FleetCounts {
            total: self.nodes.len(),
            active_alerts: self
                .alerts
                .iter()
                .filter(|alert| alert.active && !alert.acknowledged)
                .count(),
            ..FleetCounts::default()
        };
        for node in &self.nodes {
            match node.status.trim().to_ascii_lowercase().as_str() {
                "online" | "healthy" => counts.online += 1,
                "degraded" | "warning" | "warn" => counts.degraded += 1,
                _ => counts.offline += 1,
            }
        }
        counts
    }

    pub fn set_nodes(&mut self, mut nodes: Vec<NodeSummary>) {
        nodes.sort_by(|a, b| {
            a.name
                .cmp(&b.name)
                .then_with(|| a.asset_id.cmp(&b.asset_id))
        });
        if let Some(selected) = &self.selected_asset_id
            && !nodes.iter().any(|n| &n.asset_id == selected)
        {
            self.selected_asset_id = None;
        }
        self.nodes = nodes;
    }

    pub fn filtered_nodes(&self) -> Vec<&NodeSummary> {
        let needle = self.search_query.trim().to_ascii_lowercase();
        if needle.is_empty() {
            return self.nodes.iter().collect();
        }
        self.nodes
            .iter()
            .filter(|node| {
                node.name.to_ascii_lowercase().contains(&needle)
                    || node.asset_id.to_ascii_lowercase().contains(&needle)
                    || node.platform.to_ascii_lowercase().contains(&needle)
            })
            .collect()
    }

    pub fn selected_node(&self) -> Option<&NodeSummary> {
        let selected = self.selected_asset_id.as_deref()?;
        self.nodes.iter().find(|node| node.asset_id == selected)
    }

    pub fn select_node(&mut self, asset_id: Option<String>) {
        self.selected_asset_id = asset_id
            .map(|id| id.trim().to_owned())
            .filter(|id| !id.is_empty());
    }

    pub fn set_alerts(&mut self, mut alerts: Vec<AlertSummary>) {
        sort_alerts(&mut alerts);
        self.alerts = alerts;
    }

    pub fn active_alerts(&self) -> Vec<&AlertSummary> {
        self.alerts
            .iter()
            .filter(|alert| alert.active && (self.show_acknowledged_alerts || !alert.acknowledged))
            .collect()
    }

    pub fn unacknowledged_alerts(&self) -> Vec<&AlertSummary> {
        self.alerts
            .iter()
            .filter(|alert| alert.active && !alert.acknowledged)
            .collect()
    }

    pub fn acknowledge_alert_local(&mut self, asset_id: &str) -> bool {
        let mut changed = false;
        for alert in &mut self.alerts {
            if alert.asset_id == asset_id && alert.active && !alert.acknowledged {
                alert.acknowledged = true;
                changed = true;
            }
        }
        if changed {
            sort_alerts(&mut self.alerts);
        }
        changed
    }

    pub fn toggle_show_acknowledged(&mut self) {
        self.show_acknowledged_alerts = !self.show_acknowledged_alerts;
    }

    pub fn configure_settings(&mut self, hub_url: impl Into<String>, has_token: bool) -> bool {
        self.settings.has_token = has_token;
        self.settings.set_hub_url(hub_url)
    }

    pub fn set_error(&mut self, message: impl Into<String>) {
        let trimmed = message.into().trim().to_owned();
        self.last_error = (!trimmed.is_empty()).then_some(trimmed);
    }

    pub fn clear_error(&mut self) {
        self.last_error = None;
    }
}

fn sort_alerts(alerts: &mut [AlertSummary]) {
    alerts.sort_by(|a, b| {
        b.active
            .cmp(&a.active)
            .then_with(|| a.acknowledged.cmp(&b.acknowledged))
            .then_with(|| b.updated_unix.cmp(&a.updated_unix))
            .then_with(|| a.asset_name.cmp(&b.asset_name))
            .then_with(|| a.asset_id.cmp(&b.asset_id))
    });
}

#[cfg(test)]
mod tests {
    use labtether_client_core::{AlertSummary, NodeSummary};

    use super::{ConnectionState, DesktopState, FleetCounts};

    fn node(asset_id: &str, name: &str, status: &str, platform: &str) -> NodeSummary {
        NodeSummary {
            asset_id: asset_id.to_owned(),
            name: name.to_owned(),
            status: status.to_owned(),
            platform: platform.to_owned(),
            capabilities: Vec::new(),
            last_seen_unix: 1,
        }
    }

    fn alert(
        asset_id: &str,
        asset_name: &str,
        active: bool,
        acknowledged: bool,
        updated_unix: i64,
    ) -> AlertSummary {
        AlertSummary {
            asset_id: asset_id.to_owned(),
            asset_name: asset_name.to_owned(),
            summary: format!("{asset_name} disk usage high"),
            active,
            acknowledged,
            updated_unix,
        }
    }

    /// Risk: unbounded reconnect backoff or failure to reset after a clean reconnect
    /// leaves desktop users stuck offline during transient hub restarts.
    #[test]
    fn reconnect_backoff_caps_and_resets_after_connect() {
        let mut state = DesktopState::default();
        let expected = [1, 2, 4, 8, 16, 30, 30];
        for (idx, delay) in expected.into_iter().enumerate() {
            state.record_disconnect("connection refused");
            assert_eq!(
                state.connection,
                ConnectionState::Reconnecting {
                    attempt: (idx + 1) as u32,
                    delay_secs: delay,
                    reason: "connection refused".to_owned(),
                }
            );
        }

        state.mark_connected();
        assert_eq!(state.connection, ConnectionState::Connected);
        state.record_disconnect("hub restarted");
        assert_eq!(
            state.connection,
            ConnectionState::Reconnecting {
                attempt: 1,
                delay_secs: 1,
                reason: "hub restarted".to_owned(),
            }
        );
    }

    /// Risk: stale asset selection or inconsistent sorting causes actions to target
    /// a removed node after refresh while losing valid selections on live nodes.
    #[test]
    fn set_nodes_sorts_retains_live_selection_and_clears_removed_selection() {
        let mut state = DesktopState {
            selected_asset_id: Some("removed-node".to_owned()),
            ..DesktopState::default()
        };
        state.set_nodes(vec![
            node("b-id", "pve02", "online", "linux"),
            node("a-id", "nas01", "online", "linux"),
        ]);
        assert!(state.selected_asset_id.is_none());
        assert!(state.selected_node().is_none());
        let names: Vec<&str> = state.nodes.iter().map(|n| n.name.as_str()).collect();
        assert_eq!(names, vec!["nas01", "pve02"]);

        state.select_node(Some("a-id".to_owned()));
        assert_eq!(
            state.selected_node().map(|n| n.name.as_str()),
            Some("nas01")
        );

        state.set_nodes(vec![
            node("c-id", "pve03", "degraded", "linux"),
            node("a-id", "nas01", "online", "linux"),
        ]);
        assert_eq!(state.selected_asset_id.as_deref(), Some("a-id"));
        assert_eq!(
            state.selected_node().map(|n| n.asset_id.as_str()),
            Some("a-id")
        );

        state.search_query = "NAS".to_owned();
        let filtered = state.filtered_nodes();
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].asset_id, "a-id");
    }

    /// Risk: misclassifying node states or counting acknowledged/inactive alerts as active
    /// produces misleading fleet totals on the Dashboard.
    #[test]
    fn fleet_counts_aggregates_node_statuses_and_unacknowledged_active_alerts() {
        let mut state = DesktopState::default();
        state.set_nodes(vec![
            node("n1", "nas01", "online", "linux"),
            node("n2", "pve01", "healthy", "linux"),
            node("n3", "pve02", "degraded", "linux"),
            node("n4", "mac01", "offline", "macos"),
        ]);
        state.set_alerts(vec![
            alert("n3", "pve02", true, false, 200),
            alert("n4", "mac01", true, true, 150),
            alert("n1", "nas01", false, false, 100),
        ]);

        assert_eq!(
            state.fleet_counts(),
            FleetCounts {
                total: 4,
                online: 2,
                degraded: 1,
                offline: 1,
                active_alerts: 1,
            }
        );
    }

    /// Risk: acknowledging an alert fails to hide it by default or breaks visibility when
    /// toggling acknowledged alerts back into view.
    #[test]
    fn alert_acknowledge_and_filter_toggle_update_visible_alerts() {
        let mut state = DesktopState::default();
        state.set_alerts(vec![
            alert("n1", "nas01", true, false, 100),
            alert("n2", "pve01", true, false, 200),
            alert("n3", "pve02", false, false, 300),
        ]);

        let initial_ids: Vec<&str> = state
            .active_alerts()
            .iter()
            .map(|item| item.asset_id.as_str())
            .collect();
        assert_eq!(initial_ids, vec!["n2", "n1"]);

        assert!(state.acknowledge_alert_local("n2"));
        assert!(!state.acknowledge_alert_local("n2"));
        assert!(!state.acknowledge_alert_local("missing"));

        let after_ack: Vec<&str> = state
            .active_alerts()
            .iter()
            .map(|item| item.asset_id.as_str())
            .collect();
        assert_eq!(after_ack, vec!["n1"]);
        assert_eq!(state.fleet_counts().active_alerts, 1);

        state.toggle_show_acknowledged();
        let with_ack: Vec<&str> = state
            .active_alerts()
            .iter()
            .map(|item| item.asset_id.as_str())
            .collect();
        assert_eq!(with_ack, vec!["n1", "n2"]);
    }

    /// Risk: blank errors stay stuck in the error banner or clear_error fails to dismiss them.
    #[test]
    fn error_state_trims_and_clears() {
        let mut state = DesktopState::default();
        state.set_error("   ");
        assert!(state.last_error.is_none());

        state.set_error(" Hub connection timed out ");
        assert_eq!(
            state.last_error.as_deref(),
            Some("Hub connection timed out")
        );

        state.clear_error();
        assert!(state.last_error.is_none());
    }
}
