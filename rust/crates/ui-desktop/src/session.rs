//! Keeps the state in step with the Hub, and sends what a person asks for.

use std::sync::Arc;
use std::time::Duration;

use gpui::{Context, Task, Window};
use labtether_client_core::NodeSummary;
use labtether_ui_state::{
    ConnectionState, DeviceStatus, Dialog, HubAction, HubFailure, Page, ToastLevel,
};
use tokio::sync::mpsc;

use crate::clock::Clock;
use crate::services::{LivePlatformServices, PlatformServices};
use crate::{DesktopShell, HubUpdate, LiveHubConfig, hub_calls, hub_sync};

/// How long good news stays in the corner. Errors stay until they are closed.
const TOAST_TIME: Duration = Duration::from_secs(5);

/// One connection to a Hub. Dropping it ends the connection.
pub(crate) struct HubSession {
    /// Tells answers of this connection from answers of one that was replaced.
    id: u64,
    services: Arc<dyn PlatformServices>,
    _updates: Task<()>,
}

/// A connection that takes over from the current one once its Hub has answered.
pub(crate) struct Candidate {
    pub config: LiveHubConfig,
    pub session: HubSession,
}

impl DesktopShell {
    /// Uses `config` right away. The pages fill when the Hub answers.
    pub(crate) fn connect_to(&mut self, config: LiveHubConfig, cx: &mut Context<Self>) {
        self.state
            .configure_settings(config.hub_url.clone(), config.api_token.is_some());
        self.session = Some(self.start_session(config.clone(), cx));
        self.session_config = Some(config);
        self.state.begin_connect();
        cx.notify();
    }

    pub(crate) fn start_session(
        &mut self,
        config: LiveHubConfig,
        cx: &mut Context<Self>,
    ) -> HubSession {
        let (services, updates) = LivePlatformServices::start(config);
        self.listen_to(services, updates, cx)
    }

    pub(crate) fn listen_to(
        &mut self,
        services: Arc<dyn PlatformServices>,
        mut updates: mpsc::UnboundedReceiver<HubUpdate>,
        cx: &mut Context<Self>,
    ) -> HubSession {
        self.sessions_started += 1;
        let id = self.sessions_started;
        let task = cx.spawn(async move |shell, cx| {
            while let Some(update) = updates.recv().await {
                let handled = shell.update(cx, |shell, cx| shell.hub_answered(id, update, cx));
                if handled.is_err() {
                    break;
                }
            }
        });
        HubSession {
            id,
            services,
            _updates: task,
        }
    }

    fn hub_answered(&mut self, session: u64, update: HubUpdate, cx: &mut Context<Self>) {
        let is_candidate = |candidate: &Candidate| candidate.session.id == session;
        if self.candidate.as_ref().is_some_and(is_candidate) {
            match update {
                HubUpdate::SyncFailed(failure) => {
                    self.candidate_refused(failure);
                    cx.notify();
                    return;
                }
                HubUpdate::ActionDone { .. } => return,
                _ => self.candidate_accepted(cx),
            }
        }
        if self.session.as_ref().is_some_and(|live| live.id == session) {
            self.apply_hub_update(update, cx);
        }
    }

    fn apply_hub_update(&mut self, update: HubUpdate, cx: &mut Context<Self>) {
        let state = &mut self.state;
        let clock = Clock::system();
        let now = clock.now_unix();
        let connection = state.connection;
        match update {
            HubUpdate::Fleet { nodes, alerts } => {
                let same_devices = look_same(&state.nodes, &nodes, &clock);
                let old_alerts = state.alerts.to_vec();
                state.mark_connected(now);
                state.set_nodes(nodes);
                state.set_alerts(alerts);
                state.palette.refresh(&Page::ALL, &state.nodes);
                if same_devices && *state.alerts == *old_alerts && state.connection == connection {
                    return;
                }
            }
            HubUpdate::Lists(lists) => {
                state.mark_connected(now);
                hub_sync::apply_full_sync_snapshot(state, *lists, now);
            }
            HubUpdate::Unchanged => {
                state.mark_connected(now);
                if state.connection == connection {
                    return;
                }
            }
            HubUpdate::SyncFailed(failure) => {
                state.mark_offline(failure);
                if state.connection == connection {
                    return;
                }
            }
            HubUpdate::ActionDone { action, result } => self.action_done(&action, result, cx),
        }
        cx.notify();
    }

    /// Asks the Hub for everything again.
    pub(crate) fn refresh(&mut self, cx: &mut Context<Self>) {
        let Some(session) = &self.session else {
            return;
        };
        session.services.request_refresh();
        if self.state.connection != ConnectionState::Connected {
            self.state.begin_connect();
        }
        cx.notify();
    }

    /// What a button or menu item calls. Asks first when the action interrupts something.
    pub(crate) fn ask(&mut self, action: HubAction, window: &mut Window, cx: &mut Context<Self>) {
        if action.confirmation().is_some() {
            self.open_dialog(Dialog::Confirm(action), window, cx);
        } else {
            self.perform(action, cx);
        }
    }

    /// Sends `action`. The pages change only when the Hub says that it is done.
    pub(crate) fn perform(&mut self, action: HubAction, cx: &mut Context<Self>) {
        if !hub_calls::is_available(&action) || self.state.is_pending(&action) {
            return;
        }
        match &self.session {
            Some(session) => {
                session.services.run(action.clone());
                self.state.pending.push(action);
            }
            None => {
                let message = format!("{} Not connected to a Hub.", action.failed_message());
                self.notify_person(ToastLevel::Error, message, cx);
            }
        }
        cx.notify();
    }

    fn action_done(
        &mut self,
        action: &HubAction,
        result: Result<(), HubFailure>,
        cx: &mut Context<Self>,
    ) {
        self.state.pending.retain(|pending| pending != action);
        match result {
            Ok(()) => self.notify_person(ToastLevel::Success, action.done_message(), cx),
            Err(failure) => {
                let reason = failure.message(&self.state.settings.hub_url);
                let message = format!("{} {reason}", action.failed_message());
                self.notify_person(ToastLevel::Error, message, cx);
            }
        }
    }

    /// Shows a message in the corner. Good news leaves by itself.
    pub(crate) fn notify_person(
        &mut self,
        level: ToastLevel,
        message: impl Into<String>,
        cx: &mut Context<Self>,
    ) {
        let Some(id) = self.state.notifications.push(level, message) else {
            return;
        };
        if !level.stays() {
            cx.spawn(async move |shell, cx| {
                cx.background_executor().timer(TOAST_TIME).await;
                let _ = shell.update(cx, |shell, cx| shell.dismiss_toast(id, cx));
            })
            .detach();
        }
        cx.notify();
    }

    pub(crate) fn dismiss_toast(&mut self, id: u64, cx: &mut Context<Self>) {
        if self.state.notifications.dismiss(id) {
            cx.notify();
        }
    }
}

/// Devices check in all the time. A newer check-in that reads the same, such as "just now", is
/// no reason to draw. The lists that come once a minute keep "2 min ago" right.
fn look_same(old: &[NodeSummary], new: &[NodeSummary], clock: &Clock) -> bool {
    let same_but_seen_later = |old: &NodeSummary, new: &NodeSummary| {
        let mut old_now = old.clone();
        old_now.last_seen_unix = new.last_seen_unix;
        old_now == *new
            && DeviceStatus::parse(&new.status) != DeviceStatus::Offline
            && clock.ago(old.last_seen_unix) == clock.ago(new.last_seen_unix)
    };
    old.len() == new.len()
        && old
            .iter()
            .zip(new)
            .all(|(old, new)| old == new || same_but_seen_later(old, new))
}
