//! Pure client state machines for the LabTether desktop app (zero GPUI dependency).

use labtether_client_core::NodeSummary;

const MAX_RECONNECT_BACKOFF_SECS: u32 = 30;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Dashboard,
    Devices,
    Alerts,
    Settings,
}

impl Page {
    pub const ALL: [Page; 4] = [Page::Dashboard, Page::Devices, Page::Alerts, Page::Settings];

    pub const fn title(self) -> &'static str {
        match self {
            Page::Dashboard => "Dashboard",
            Page::Devices => "Devices",
            Page::Alerts => "Alerts",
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

#[derive(Debug, Clone)]
pub struct DesktopState {
    pub active_page: Page,
    pub connection: ConnectionState,
    pub nodes: Vec<NodeSummary>,
    pub search_query: String,
    pub selected_asset_id: Option<String>,
}

impl Default for DesktopState {
    fn default() -> Self {
        Self {
            active_page: Page::Dashboard,
            connection: ConnectionState::Disconnected,
            nodes: Vec::new(),
            search_query: String::new(),
            selected_asset_id: None,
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
}

#[cfg(test)]
mod tests {
    use labtether_client_core::NodeSummary;

    use super::{ConnectionState, DesktopState};

    fn node(asset_id: &str, name: &str, platform: &str) -> NodeSummary {
        NodeSummary {
            asset_id: asset_id.to_owned(),
            name: name.to_owned(),
            status: "online".to_owned(),
            platform: platform.to_owned(),
            capabilities: Vec::new(),
            last_seen_unix: 1,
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
    /// a removed node after refresh.
    #[test]
    fn set_nodes_sorts_deterministically_and_clears_removed_selection() {
        let mut state = DesktopState {
            selected_asset_id: Some("removed-node".to_owned()),
            ..DesktopState::default()
        };
        state.set_nodes(vec![
            node("b-id", "pve02", "linux"),
            node("a-id", "nas01", "linux"),
        ]);
        assert!(state.selected_asset_id.is_none());
        let names: Vec<&str> = state.nodes.iter().map(|n| n.name.as_str()).collect();
        assert_eq!(names, vec!["nas01", "pve02"]);

        state.search_query = "NAS".to_owned();
        let filtered = state.filtered_nodes();
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].asset_id, "a-id");
    }
}
