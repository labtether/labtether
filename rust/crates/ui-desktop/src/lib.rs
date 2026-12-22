//! GPUI desktop shell for LabTether wired to `labtether-ui-state` and `labtether-ui-kit`.

pub mod keybindings;
mod live;
pub mod live_actions;
pub mod live_full;
pub mod live_ws;
pub mod services;
mod views;

use std::sync::Arc;

use gpui::{Context, IntoElement, ParentElement, Render, Styled, Task, Window, div, px};
use labtether_client_core::ClientError;
use labtether_ui_kit::{DARK_PALETTE, to_gpui_rgb};
use labtether_ui_state::{
    AccessUiEvent, AdminUiEvent, AutomationUiEvent, DesktopState, InfraUiEvent, ModalSubmission,
    ModalUiEvent, NotificationUiEvent, Page, PaletteTarget, PaletteUiEvent,
};
use tokio::sync::mpsc;

pub use live::{HubUpdate, LiveHubConfig};
pub use services::{LivePlatformServices, PlatformServices};
use views::{connection_status_label, render_error_banner, render_sidebar, scroll_page};

struct LiveHubSession {
    _task: Task<()>,
    services: Arc<dyn PlatformServices>,
}

pub struct DesktopShell {
    state: DesktopState,
    live: Option<LiveHubSession>,
    #[cfg(test)]
    render_count: usize,
}

impl DesktopShell {
    pub fn new(state: DesktopState) -> Self {
        Self {
            state,
            live: None,
            #[cfg(test)]
            render_count: 0,
        }
    }

    pub fn with_live_hub(
        mut state: DesktopState,
        config: LiveHubConfig,
        cx: &mut Context<Self>,
    ) -> Result<Self, ClientError> {
        let has_token = config
            .api_token
            .as_deref()
            .is_some_and(|token| !token.trim().is_empty());
        let hub_url = config.hub_url.clone();
        let (services, updates) = LivePlatformServices::start(config)?;
        state.configure_settings(hub_url, has_token);
        state.clear_error();
        state.begin_connect();

        Ok(Self::with_services(state, services, updates, cx))
    }

    /// Mounts the desktop shell against any [`PlatformServices`] transport implementation.
    pub fn with_services(
        state: DesktopState,
        services: Arc<dyn PlatformServices>,
        mut updates: mpsc::UnboundedReceiver<HubUpdate>,
        cx: &mut Context<Self>,
    ) -> Self {
        let task = cx.spawn(async move |weak, cx| {
            while let Some(update) = updates.recv().await {
                let updated = weak.update(cx, |shell, cx| {
                    shell.apply_hub_update(update, cx);
                });
                if updated.is_err() {
                    break;
                }
            }
        });

        Self {
            state,
            live: Some(LiveHubSession {
                _task: task,
                services,
            }),
            #[cfg(test)]
            render_count: 0,
        }
    }

    pub fn state(&self) -> &DesktopState {
        &self.state
    }

    pub fn update_state(&mut self, update: impl FnOnce(&mut DesktopState), cx: &mut Context<Self>) {
        update(&mut self.state);
        cx.notify();
    }

    pub fn status_label(&self) -> String {
        connection_status_label(&self.state.connection)
    }

    pub(crate) fn select_page(&mut self, page: Page, cx: &mut Context<Self>) {
        self.state.select_page(page);
        cx.notify();
    }

    pub(crate) fn select_node(&mut self, asset_id: Option<String>, cx: &mut Context<Self>) {
        self.state.select_node(asset_id);
        cx.notify();
    }

    pub(crate) fn acknowledge_alert(&mut self, asset_id: &str, cx: &mut Context<Self>) {
        if self.state.acknowledge_alert_local(asset_id) {
            if let Some(live) = &self.live {
                live.services.acknowledge_alert(asset_id.to_owned());
            }
            cx.notify();
        }
    }

    pub(crate) fn toggle_show_acknowledged(&mut self, cx: &mut Context<Self>) {
        self.state.toggle_show_acknowledged();
        cx.notify();
    }

    pub(crate) fn request_reconnect(&mut self, cx: &mut Context<Self>) {
        self.state.clear_error();
        self.state.begin_connect();
        if let Some(live) = &self.live {
            live.services.request_refresh();
        }
        cx.notify();
    }

    pub(crate) fn dismiss_error(&mut self, cx: &mut Context<Self>) {
        self.state.clear_error();
        cx.notify();
    }

    pub(crate) fn handle_infra_event(&mut self, event: InfraUiEvent, cx: &mut Context<Self>) {
        if self.state.infra.apply_event(event) {
            cx.notify();
        }
    }

    pub(crate) fn handle_access_event(&mut self, event: AccessUiEvent, cx: &mut Context<Self>) {
        if self.state.access.apply_event(event) {
            cx.notify();
        }
    }

    pub(crate) fn handle_automation_event(
        &mut self,
        event: AutomationUiEvent,
        cx: &mut Context<Self>,
    ) {
        if self.state.automation.apply_event(&event) {
            cx.notify();
        }
    }

    pub(crate) fn handle_admin_event(&mut self, event: AdminUiEvent, cx: &mut Context<Self>) {
        if self.state.admin.apply_event(event) {
            cx.notify();
        }
    }

    pub(crate) fn handle_palette_event(&mut self, event: PaletteUiEvent, cx: &mut Context<Self>) {
        if let Some(target) = self
            .state
            .palette
            .apply_event(event, &Page::ALL, &self.state.nodes)
        {
            match target {
                PaletteTarget::Page(page) => self.state.select_page(page),
                PaletteTarget::Device(asset_id) => {
                    self.state.select_page(Page::Devices);
                    self.state.select_node(Some(asset_id));
                }
            }
        }
        cx.notify();
    }

    pub(crate) fn handle_modal_event(&mut self, event: ModalUiEvent, cx: &mut Context<Self>) {
        if let Some(ModalSubmission::SaveConnection { hub_url, .. }) =
            self.state.modals.apply_event(event)
        {
            let has_token = self.state.settings.has_token;
            self.state.configure_settings(hub_url, has_token);
        }
        cx.notify();
    }

    pub(crate) fn handle_notification_event(
        &mut self,
        event: NotificationUiEvent,
        cx: &mut Context<Self>,
    ) {
        if self.state.notifications.apply_event(event) {
            cx.notify();
        }
    }

    fn open_palette(&mut self, cx: &mut Context<Self>) {
        self.handle_palette_event(PaletteUiEvent::Open, cx);
    }

    fn open_alerts(&mut self, cx: &mut Context<Self>) {
        self.select_page(Page::Alerts, cx);
    }

    fn apply_hub_update(&mut self, update: HubUpdate, cx: &mut Context<Self>) {
        match update {
            HubUpdate::Synced {
                nodes,
                alerts,
                full,
            } => {
                self.state.mark_connected();
                self.state.clear_error();
                self.state.set_nodes(nodes);
                self.state.set_alerts(alerts);
                live_full::apply_full_sync_snapshot(&mut self.state, *full);
                cx.notify();
            }
            HubUpdate::SyncFailed { message } => {
                self.state.record_disconnect(message.as_str());
                self.state.set_error(message);
                cx.notify();
            }
            HubUpdate::AlertAckFailed { asset_id, message } => {
                let target = self
                    .state
                    .alerts
                    .iter()
                    .find(|alert| alert.asset_id == asset_id)
                    .map(|alert| alert.asset_name.as_str())
                    .or_else(|| {
                        self.state
                            .nodes
                            .iter()
                            .find(|node| node.asset_id == asset_id)
                            .map(|node| node.name.as_str())
                    });
                let banner = match target {
                    Some(name) if !name.trim().is_empty() => format!("{name}: {message}"),
                    _ => message,
                };
                self.state.set_error(banner);
                if let Some(live) = &self.live {
                    live.services.request_refresh();
                }
                cx.notify();
            }
        }
    }
}

impl Render for DesktopShell {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(test)]
        {
            self.render_count = self.render_count.saturating_add(1);
        }

        let palette = DARK_PALETTE;
        let sidebar = render_sidebar(&self.state, cx);
        let page_view = match self.state.active_page {
            Page::Dashboard => views::dashboard::render(&self.state, cx),
            Page::Devices => views::devices::render(&self.state, cx),
            Page::Topology => {
                views::topology::render(&self.state.infra, cx, Self::handle_infra_event)
            }
            Page::Services => {
                views::services::render(&self.state.infra, cx, Self::handle_infra_event)
            }
            Page::Containers => {
                views::containers::render(&self.state.infra, cx, Self::handle_infra_event)
            }
            Page::Terminal => {
                views::terminal::render(&self.state.access, cx, Self::handle_access_event)
            }
            Page::Files => views::files::render(&self.state.access, cx, Self::handle_access_event),
            Page::RemoteView => {
                views::remote_view::render(&self.state.access, cx, Self::handle_access_event)
            }
            Page::Logs => views::logs::render(&self.state.access, cx, Self::handle_access_event),
            Page::Alerts => views::alerts::render(&self.state, cx),
            Page::Actions => {
                views::actions::render(&self.state.automation, cx, Self::handle_automation_event)
            }
            Page::Webhooks => {
                views::webhooks::render(&self.state.automation, cx, Self::handle_automation_event)
            }
            Page::Schedules => {
                views::schedules::render(&self.state.automation, cx, Self::handle_automation_event)
            }
            Page::Groups => views::groups::render(&self.state.infra, cx, Self::handle_infra_event),
            Page::Health => {
                views::health::render(&self.state.automation, cx, Self::handle_automation_event)
            }
            Page::Users => views::users::render(&self.state.admin, cx, Self::handle_admin_event),
            Page::Security => {
                views::security::render(&self.state.admin, cx, Self::handle_admin_event)
            }
            Page::AuditLog => {
                views::audit_log::render(&self.state.admin, cx, Self::handle_admin_event)
            }
            Page::Settings => views::settings::render(&self.state, cx),
        };

        let header = views::status_bar::render_header_bar(
            &self.state,
            cx,
            Self::open_palette,
            Self::open_alerts,
        );
        let mut content = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w(px(0.0))
            .p(px(24.0))
            .gap(px(16.0))
            .child(header.flex_none());
        if let Some(err) = &self.state.last_error {
            content = content.child(render_error_banner(err, cx));
        }

        let palette_entries = if self.state.palette.open {
            self.state
                .palette
                .filter_entries(&Page::ALL, &self.state.nodes)
        } else {
            Vec::new()
        };
        let toast_stack = views::status_bar::render_toast_stack(
            &self.state.notifications,
            cx,
            Self::handle_notification_event,
        );
        let modal_overlay = views::modals::render(&self.state.modals, cx, Self::handle_modal_event);
        let palette_overlay = views::command_palette::render(
            &self.state.palette,
            &palette_entries,
            cx,
            Self::handle_palette_event,
        );

        div()
            .relative()
            .flex()
            .flex_row()
            .size_full()
            .bg(to_gpui_rgb(palette.canvas))
            .text_color(to_gpui_rgb(palette.text_primary))
            .child(sidebar)
            .child(content.child(scroll_page(self.state.active_page, page_view)))
            .child(toast_stack)
            .child(modal_overlay)
            .child(palette_overlay)
    }
}

#[cfg(test)]
mod tests {
    use gpui::{Modifiers, TestAppContext, VisualTestContext};
    use labtether_client_core::{AlertSummary, NodeSummary};
    use labtether_ui_state::{ConnectionState, DesktopState, Page};

    use super::DesktopShell;

    fn node(id: &str, name: &str, status: &str, platform: &str, caps: &[&str]) -> NodeSummary {
        NodeSummary {
            asset_id: id.to_owned(),
            name: name.to_owned(),
            status: status.to_owned(),
            platform: platform.to_owned(),
            capabilities: caps.iter().copied().map(str::to_owned).collect(),
            last_seen_unix: 1_797_781_735,
        }
    }

    fn alert(id: &str, name: &str, summary: &str, updated_unix: i64) -> AlertSummary {
        AlertSummary {
            asset_id: id.to_owned(),
            asset_name: name.to_owned(),
            summary: summary.to_owned(),
            active: true,
            acknowledged: false,
            updated_unix,
        }
    }

    fn click_selector(cx: &mut VisualTestContext, selector: &'static str) {
        let bounds = cx
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("expected rendered bounds for selector `{selector}`"));
        cx.simulate_click(bounds.center(), Modifiers::none());
        cx.run_until_parked();
    }

    /// Risk: GPUI click handlers, sidebar navigation, device selection, alert acknowledgement,
    /// or reconnect controls fail to mutate state and trigger redraws across the 4 pages.
    #[gpui::test]
    fn desktop_shell_handles_navigation_selection_alerts_and_reconnect_clicks(
        cx: &mut TestAppContext,
    ) {
        let mut initial = DesktopState::default();
        assert!(initial.configure_settings("http://192.0.2.10:8080", true));
        initial.mark_connected();
        initial.set_nodes(vec![
            node("node-pve01", "pve01", "degraded", "linux", &["terminal"]),
            node(
                "node-nas01",
                "nas01",
                "online",
                "linux",
                &["terminal", "files"],
            ),
            node("node-mac01", "mac01", "offline", "macos", &[]),
        ]);
        initial.set_alerts(vec![
            alert("node-pve01", "pve01", "CPU temperature high", 1_797_781_740),
            alert("node-nas01", "nas01", "ZFS scrub warning", 1_797_781_738),
        ]);

        let (view, cx) = cx.add_window_view(|_window, _cx| DesktopShell::new(initial));
        let mut renders = view.read_with(cx, |shell, _| {
            let counts = shell.state().fleet_counts();
            assert_eq!(shell.state().active_page, Page::Dashboard);
            assert_eq!(shell.status_label(), "Online");
            assert_eq!((counts.online, counts.degraded, counts.offline), (1, 1, 1));
            assert_eq!(counts.active_alerts, 2);
            assert!(shell.render_count >= 1, "initial mount must render");
            shell.render_count
        });

        click_selector(cx, "nav-devices");
        renders = view.read_with(cx, |shell, _| {
            assert_eq!(shell.state().active_page, Page::Devices);
            assert!(shell.state().selected_node().is_none());
            assert!(shell.render_count > renders);
            shell.render_count
        });

        click_selector(cx, "device-row-node-nas01");
        renders = view.read_with(cx, |shell, _| {
            assert_eq!(
                shell.state().selected_node().map(|n| n.asset_id.as_str()),
                Some("node-nas01")
            );
            assert!(shell.render_count > renders);
            shell.render_count
        });

        click_selector(cx, "nav-alerts");
        click_selector(cx, "ack-alert-node-nas01");
        renders = view.read_with(cx, |shell, _| {
            assert_eq!(shell.state().active_page, Page::Alerts);
            assert_eq!(shell.state().active_alerts().len(), 1);
            assert_eq!(shell.state().fleet_counts().active_alerts, 1);
            assert!(shell.render_count > renders);
            shell.render_count
        });

        click_selector(cx, "toggle-acknowledged-alerts");
        renders = view.read_with(cx, |shell, _| {
            assert!(shell.state().show_acknowledged_alerts);
            assert_eq!(shell.state().active_alerts().len(), 2);
            assert!(shell.render_count > renders);
            shell.render_count
        });

        click_selector(cx, "nav-settings");
        click_selector(cx, "reconnect-button");
        renders = view.read_with(cx, |shell, _| {
            assert_eq!(shell.state().active_page, Page::Settings);
            assert_eq!(shell.state().connection, ConnectionState::Connecting);
            assert_eq!(shell.status_label(), "Connecting");
            assert!(shell.render_count > renders);
            shell.render_count
        });

        click_selector(cx, "nav-dashboard");
        view.read_with(cx, |shell, _| {
            assert_eq!(shell.state().active_page, Page::Dashboard);
            assert!(shell.render_count > renders);
        });
    }

    /// Risk: empty inventory, invalid settings URL, reconnecting backoff, or error banners
    /// cause panics or leave stale error banners un-dismissible in GPUI views.
    #[gpui::test]
    fn desktop_shell_renders_empty_error_and_reconnecting_states(cx: &mut TestAppContext) {
        let (view, cx) =
            cx.add_window_view(|_window, _cx| DesktopShell::new(DesktopState::default()));

        view.update(cx, |shell, cx| {
            shell.update_state(
                |state| {
                    assert!(!state.configure_settings("http:///", false));
                    state.record_disconnect("hub restarted");
                    state.set_error("Hub request timed out");
                },
                cx,
            );
        });
        cx.run_until_parked();

        view.read_with(cx, |shell, _| {
            assert_eq!(shell.status_label(), "Reconnecting in 1s");
            assert!(shell.state().settings.validation_error.is_some());
            assert_eq!(
                shell.state().last_error.as_deref(),
                Some("Hub request timed out")
            );
        });

        for selector in ["nav-devices", "nav-alerts", "nav-settings"] {
            click_selector(cx, selector);
        }

        click_selector(cx, "dismiss-error");
        view.read_with(cx, |shell, _| assert!(shell.state().last_error.is_none()));

        click_selector(cx, "reconnect-button");
        view.read_with(cx, |shell, _| {
            assert_eq!(shell.state().connection, ConnectionState::Connecting);
            assert_eq!(shell.status_label(), "Connecting");
        });
    }
}
