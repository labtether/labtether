//! Keeps the state in step with the Hub, and sends what a person asks for.

use std::sync::Arc;
use std::time::Duration;

use gpui::{Context, Task, Window};
use labtether_client_core::people::SignedIn;
use labtether_ui_state::forms::{Form, OpenForm};
use labtether_ui_state::{
    ConnectionState, DeviceStatus, Dialog, HubAction, HubFailure, NodeRecord, Page, ToastLevel,
    sort_alerts, sort_devices,
};
use tokio::sync::mpsc;

use crate::clock::Clock;
use crate::live_docker::DockerUpdate;
use crate::live_incidents::IncidentLook;
use crate::services::{LivePlatformServices, LogQuery, PlatformServices, Watch};
use crate::{DesktopShell, DockerCommand, HubUpdate, LiveHubConfig, hub_sync};

/// How long good news stays in the corner. Errors stay until they are closed.
const TOAST_TIME: Duration = Duration::from_secs(5);
/// "2 min ago" and "Expires 21:12" need a new look now and then.
const REDRAW_TIME: Duration = Duration::from_secs(60);
/// Cap container log-stream redraws at 120 Hz so noisy containers never flood the UI thread.
const LOG_REDRAW_COOLDOWN: Duration = Duration::from_millis(8);

/// One connection to a Hub. Dropping it ends the connection.
pub(crate) struct HubSession {
    /// Tells answers of this connection from answers of one that was replaced.
    id: u64,
    pub services: Arc<dyn PlatformServices>,
    /// What the Hub side knows about the screen.
    watched: Option<Watch>,
    /// Which incidents it was asked to follow. `None` before the first time.
    pub looked: Option<Option<IncidentLook>>,
    _updates: Task<()>,
}

/// A connection that takes over from the current one once its Hub has answered.
pub(crate) struct Candidate {
    pub config: LiveHubConfig,
    pub session: HubSession,
}

/// A dialog that an answer of the Hub asks for. It opens with the next frame, because an answer
/// does not know the window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NextDialog {
    CreateOwner,
    SignIn,
    /// The next field of the dialog that is open.
    NextField,
}

impl LiveHubConfig {
    /// From now on the app is this person.
    pub(crate) fn continue_as(&mut self, who: SignedIn) {
        self.sign_in = None;
        self.api_token = Some(who.token);
        self.username = Some(who.username);
    }
}

impl DesktopShell {
    /// Uses `config` right away. The pages fill when the Hub answers.
    pub(crate) fn connect_to(&mut self, config: LiveHubConfig, cx: &mut Context<Self>) {
        self.leave_screen(cx);
        self.show_config(&config);
        self.session = Some(self.start_session(config.clone(), cx));
        self.session_config = Some(config);
        self.state.begin_connect();
        cx.notify();
    }

    pub(crate) fn show_config(&mut self, config: &LiveHubConfig) {
        self.state
            .configure_settings(config.hub_url.clone(), config.api_token.is_some());
        self.state.settings.username = config.username.clone();
        self.state.settings.single_sign_on = config.single_sign_on;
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
            while let Some(first) = updates.recv().await {
                let mut batch = vec![first];
                while let Ok(more) = updates.try_recv() {
                    batch.push(more);
                }
                let handled = shell.update(cx, |shell, cx| shell.hub_answered_batch(id, batch, cx));
                if handled.is_err() {
                    break;
                }
            }
        });
        HubSession {
            id,
            services,
            watched: None,
            looked: None,
            _updates: task,
        }
    }

    /// Draws once a minute, so that relative times stay right.
    pub(crate) fn keep_times_fresh(cx: &mut Context<Self>) -> Task<()> {
        cx.spawn(async move |shell, cx| {
            loop {
                cx.background_executor().timer(REDRAW_TIME).await;
                if shell.update(cx, |_, cx| cx.notify()).is_err() {
                    break;
                }
            }
        })
    }

    /// Tells the Hub side what is on screen, so that it asks for that first and most.
    pub(crate) fn say_what_is_on_screen(&mut self) {
        if self.session.is_none() {
            return;
        }
        let logs = &self.state.access.logs;
        let filter = logs.rows().filter();
        let watch = Watch {
            page: self.state.active_page,
            logs: (!logs.is_paused()).then(|| LogQuery {
                asset_id: filter.device.as_ref().map(|device| device.id.clone()),
                level: filter.level,
            }),
            adding_device: matches!(
                &self.state.dialog,
                Some(Dialog::Form(open))
                    if matches!(&open.form, Form::AddDevice(form) if form.token.is_some())
            ),
            device: (self.state.active_page == Page::Devices)
                .then(|| self.state.device_query())
                .flatten(),
        };
        let docker = self.docker_watch();
        if let Some(session) = &mut self.session
            && self.docker.watched.as_ref() != Some(&(session.id, docker.clone()))
        {
            session
                .services
                .docker(DockerCommand::Watch(docker.clone()));
            self.docker.watched = Some((session.id, docker));
        }
        if let Some(session) = &mut self.session
            && session.watched.as_ref() != Some(&watch)
        {
            session.services.watch(watch.clone());
            session.watched = Some(watch);
        }
        self.follow_incidents();
    }

    /// Opens the dialog that an answer of the Hub asked for.
    pub(crate) fn open_next_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(next) = self.next_dialog.take() else {
            return;
        };
        cx.defer_in(window, move |shell, window, cx| match next {
            // Not on top of what a person has open. The Users page offers it, too.
            NextDialog::CreateOwner if shell.state.dialog.is_none() => {
                shell.open_form(Form::Owner, window, cx);
            }
            NextDialog::CreateOwner => {}
            NextDialog::SignIn => shell.sign_in_again(window, cx),
            NextDialog::NextField => shell.focus_next_field(window, cx),
        });
    }

    fn hub_answered_batch(&mut self, session: u64, batch: Vec<HubUpdate>, cx: &mut Context<Self>) {
        let mut notify_now = false;
        let mut log_lines_only = false;
        for update in batch {
            let is_log_lines = matches!(&update, HubUpdate::Docker(DockerUpdate::Lines { .. }));
            let changed = self.hub_answered_one(session, update, cx);
            if changed {
                if is_log_lines {
                    log_lines_only = true;
                } else {
                    notify_now = true;
                }
            }
        }
        if notify_now {
            self.log_redraw_dirty = false;
            cx.notify();
        } else if log_lines_only {
            self.notify_log_lines(cx);
        }
    }

    fn notify_log_lines(&mut self, cx: &mut Context<Self>) {
        if self.log_redraw_cooling {
            self.log_redraw_dirty = true;
            return;
        }
        self.log_redraw_cooling = true;
        self.log_redraw_dirty = false;
        cx.notify();
        cx.spawn(async move |shell, cx| {
            cx.background_executor().timer(LOG_REDRAW_COOLDOWN).await;
            let _ = shell.update(cx, |shell, cx| {
                shell.log_redraw_cooling = false;
                if std::mem::take(&mut shell.log_redraw_dirty) {
                    shell.notify_log_lines(cx);
                }
            });
        })
        .detach();
    }

    fn hub_answered_one(
        &mut self,
        session: u64,
        update: HubUpdate,
        cx: &mut Context<Self>,
    ) -> bool {
        if let Some(candidate) = &mut self.candidate
            && candidate.session.id == session
        {
            match update {
                HubUpdate::SignedIn(who) => {
                    candidate.config.continue_as(who);
                    if candidate.config.single_sign_on {
                        // The browser is in front.
                        cx.activate(true);
                    }
                    return false;
                }
                HubUpdate::CodeNeeded => {
                    self.code_needed(cx);
                    return false;
                }
                HubUpdate::CodeRefused(failure) => {
                    self.code_refused(&failure, cx);
                    return false;
                }
                HubUpdate::OpenBrowser(page) => {
                    self.sign_in_on(page, cx);
                    return false;
                }
                HubUpdate::SyncFailed(failure) => {
                    self.candidate_refused(failure);
                    return true;
                }
                HubUpdate::ActionDone { .. }
                | HubUpdate::FormDone { .. }
                | HubUpdate::Device { .. } => return false,
                _ => self.candidate_accepted(cx),
            }
        }
        if self.session.as_ref().is_some_and(|live| live.id == session) {
            return self.apply_hub_update(update, cx);
        }
        false
    }

    fn apply_hub_update(&mut self, update: HubUpdate, cx: &mut Context<Self>) -> bool {
        let state = &mut self.state;
        let now = Clock::system().now_unix();
        let connection = state.connection.clone();
        let mut changed = false;
        match update {
            HubUpdate::SignedIn(_)
            | HubUpdate::CodeNeeded
            | HubUpdate::CodeRefused(_)
            | HubUpdate::OpenBrowser(_) => {}
            HubUpdate::Fleet { nodes, alerts } => {
                state.mark_connected(now);
                if let Some(mut nodes) = nodes {
                    // The pages keep them in this order, too.
                    sort_devices(&mut nodes);
                    if look_same(&state.nodes, &nodes, now) {
                        state.nodes.update_in_place(nodes, |old, next| {
                            old.summary.last_seen_unix = next.summary.last_seen_unix;
                            old.metrics = next.metrics;
                        });
                    } else {
                        changed = true;
                        state.set_nodes(nodes);
                        state.refresh_palette();
                    }
                }
                if let Some(mut alerts) = alerts {
                    sort_alerts(&mut alerts);
                    if *state.alerts != *alerts {
                        state.set_alerts(alerts);
                        changed = true;
                    }
                }
            }
            HubUpdate::Lists(lists) => {
                state.mark_connected(now);
                let had_accounts = state.admin.account_exists;
                let had_lists = state.lists_loaded;
                let affects = !had_lists
                    || state.dialog.is_some()
                    || state.palette.open
                    || lists.affects_page(state.active_page);
                let any_changed = hub_sync::apply_full_sync_snapshot(state, *lists);
                state.refresh_palette();
                if state.admin.account_exists == Some(false) && had_accounts.is_none() {
                    self.next_dialog = Some(NextDialog::CreateOwner);
                    changed = true;
                } else {
                    changed |= any_changed && affects;
                }
            }
            HubUpdate::Unchanged => state.mark_connected(now),
            HubUpdate::SyncFailed(failure) => state.mark_offline(failure),
            HubUpdate::ActionDone { action, result } => {
                self.action_done(action, result, now, cx);
                changed = true;
            }
            HubUpdate::Device { query, result } => {
                let view = state.device_view.as_mut();
                changed = view.is_some_and(|view| view.take(&query, result));
            }
            HubUpdate::FormDone { id, result } => {
                self.form_done(id, result, cx);
                changed = true;
            }
            HubUpdate::Files(update) => changed = self.files_answered(update, now, cx),
            HubUpdate::Docker(update) => changed = self.docker_answered(update, now, cx),
            HubUpdate::Incidents(update) => changed = self.incidents_answered(update, cx),
        }
        let connection_changed = self.state.connection != connection;
        if connection_changed && let Some(session) = &mut self.session {
            // A Hub that was not there has not heard what to follow.
            session.looked = None;
            self.docker.watched = None;
        }
        changed || connection_changed
    }

    /// Asks the Hub for everything again.
    pub(crate) fn refresh(&mut self, cx: &mut Context<Self>) {
        let Some(session) = &mut self.session else {
            return;
        };
        session.services.request_refresh();
        session.looked = None;
        self.reload_files();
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
        if !self.state.allows(&action) || self.state.is_pending(&action) {
            return;
        }
        let Some(session) = &self.session else {
            let message = format!("{} Not connected to a Hub.", action.failed_message());
            self.notify_person(ToastLevel::Error, message, cx);
            return;
        };
        session.services.run(action.clone());
        let automation = &mut self.state.automation;
        // The panel shows how the run goes.
        match &action {
            HubAction::RunAction(target) => {
                automation.reports.remove(&target.id);
                automation.selected_action_id = Some(target.id.clone());
            }
            HubAction::RunSchedule(target) => {
                automation.reports.remove(&target.id);
                automation.selected_schedule_id = Some(target.id.clone());
            }
            _ => {}
        }
        self.state.pending.push(action);
        cx.notify();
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

    /// The reason in words for a person, with the address of the Hub in it.
    pub(crate) fn reason(&self, failure: &HubFailure) -> String {
        failure.message(&self.state.settings.hub_url)
    }

    /// The open form, if it is still the one with this ID.
    pub(crate) fn form_with_id(&mut self, id: u64) -> Option<&mut OpenForm> {
        self.state.form_mut().filter(|form| form.id == id)
    }
}

/// The measurements as the pages write them, so that a change behind the comma draws nothing.
fn measured_words(node: &NodeRecord) -> Option<[Option<i64>; 6]> {
    let metrics = node.metrics.as_ref()?;
    let whole = |value: Option<f64>| value.map(|value| value.round() as i64);
    // Two digits of a rate: 1.2 MB/s and 1.3 MB/s differ, 1.23 and 1.24 do not.
    let rate = |value: Option<f64>| {
        value.map(|value| {
            let digits = 10_f64.powf(value.max(1.0).log10().floor() - 1.0);
            (value / digits).round() as i64 + digits as i64 * 100
        })
    };
    Some([
        whole(metrics.cpu_percent),
        whole(metrics.memory_percent),
        whole(metrics.disk_percent),
        whole(metrics.temperature_celsius),
        rate(metrics.network_rx_bytes_per_sec),
        rate(metrics.network_tx_bytes_per_sec),
    ])
}

/// Relative-time bucket matching `Clock::ago` without allocating strings.
fn ago_bucket(now_unix: i64, seen_unix: i64) -> (u8, i64) {
    let seconds = (now_unix - seen_unix).max(0);
    match seconds {
        0..60 => (0, 0),
        60..3_600 => (1, seconds / 60),
        3_600..86_400 => (2, seconds / 3_600),
        _ => (3, seconds / 86_400),
    }
}

/// Devices check in all the time. A newer check-in that reads the same, such as "just now", is
/// no reason to draw. The redraw once a minute keeps "2 min ago" right.
fn look_same(old: &[NodeRecord], new: &[NodeRecord], now_unix: i64) -> bool {
    let same_but_seen_later = |old: &NodeRecord, new: &NodeRecord| {
        old.summary.asset_id == new.summary.asset_id
            && old.summary.name == new.summary.name
            && old.summary.status == new.summary.status
            && old.summary.platform == new.summary.platform
            && old.summary.capabilities == new.summary.capabilities
            && old.device_type == new.device_type
            && old.source == new.source
            && old.connected == new.connected
            && old.agent_version == new.agent_version
            && old.breaches == new.breaches
            && measured_words(old) == measured_words(new)
            && DeviceStatus::parse(&new.status) != DeviceStatus::Offline
            && ago_bucket(now_unix, old.last_seen_unix) == ago_bucket(now_unix, new.last_seen_unix)
    };
    old.len() == new.len()
        && old
            .iter()
            .zip(new)
            .all(|(old, new)| old == new || same_but_seen_later(old, new))
}
