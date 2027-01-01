//! GPUI desktop shell for LabTether, on top of `labtether-ui-state` and `labtether-ui-kit`.
//!
//! - `views` draws the pages. They read the state and never talk to the Hub.
//! - `session` keeps the state in step with the Hub and sends what a person asks for, and
//!   `answers` says how it went.
//! - `live`, `live_sync` and `live_events` talk to the Hub on a thread of their own.
//! - `device_page` opens the view of one device, and `device_watch` asks for its open part.
//! - `hub_lists` names the lists of the Hub, and `hub_map` and `hub_records` turn them
//!   into rows.
//! - `live_sign_in` and `browser_sign_in` sign a person in on that thread.
//! - `web` is what only a browser needs, and `tasks` runs work beside the window in both.
//! - `launch` opens the window first and then finds the Hub.
//! - `connect` sets up the Hub, and `store` remembers it.
//! - `incidents` is what a person does with incidents, and `live_incidents` asks the Hub.
//! - `remote_view` shows the screen of a device, and `recording_player` a recording of it.
//! - `terminal` is a shell on a device, from the socket to the cells on screen.
//! - `files` is what a person does on the Files page, `live_files` asks the Hub for it,
//!   and `file_dialogs` asks for files of this computer.
//! - `docker` is what a person does on the Containers page, `docker_form` runs its forms, and
//!   `live_docker` and `docker_calls` ask the Hub for it.
//! - `form_dialog` and `record_dialog` run the forms, and `hub_calls` sends every change.

#[cfg(any(test, target_family = "wasm"))]
mod address;
mod answers;
mod appearance;
#[cfg(not(target_family = "wasm"))]
mod browser_sign_in;
mod clock;
mod connect;
mod connect_steps;
mod connection_form;
mod device_page;
mod device_watch;
mod docker;
mod docker_calls;
mod docker_form;
mod docker_registry_form;
mod file_dialogs;
mod files;
mod form_dialog;
mod hub_calls;
mod hub_lists;
mod hub_map;
mod hub_records;
pub mod hub_sync;
mod incidents;
mod inputs;
pub mod keybindings;
mod launch;
mod live;
mod live_docker;
mod live_events;
mod live_files;
mod live_incidents;
mod live_sign_in;
mod live_sync;
mod record_dialog;
mod recording_player;
mod remote_view;
pub mod services;
mod session;
mod sign_in_calls;
mod sign_in_dialog;
mod store;
mod tasks;
mod terminal;
mod views;
#[cfg(target_family = "wasm")]
mod web;

use std::sync::Arc;

use gpui::{
    ClipboardItem, Context, Entity, FocusHandle, ScrollHandle, ScrollStrategy, SharedString,
    Subscription, Task, UniformListScrollHandle, Window,
};
pub use labtether_ui_kit::IconAssets;
#[cfg(not(any(target_os = "macos", target_os = "windows", target_family = "wasm")))]
use labtether_ui_kit::resolve_ui_font;
use labtether_ui_kit::ui_font;
use labtether_ui_state::{
    DesktopState, Dialog, Page, PaletteTarget, PaletteUiEvent, Target, ToastLevel,
};
use tokio::sync::mpsc;

use appearance::Appearance;
pub use clock::Clock;
use docker::DockerUi;
pub use docker_calls::DockerAnswer;
use form_dialog::FormInputs;
pub use hub_lists::{FullSyncSnapshot, ListAnswer};
use inputs::Inputs;
pub use launch::{Environment, Startup, warm_startup};
pub use live::{ActionAnswer, DEFAULT_POLL_INTERVAL, HubUpdate, LiveHubConfig};
pub use live_docker::{DockerCommand, DockerUpdate, DockerWatch, LogStart};
pub use live_files::{FileCommand, FileUpdate, NotTransferred};
pub use live_incidents::{IncidentCommand, IncidentLook, IncidentUpdate};
pub use live_sign_in::SignInWith;
use recording_player::RecordingPlayer;
use remote_view::RemoteScreen;
pub use services::{LivePlatformServices, LogQuery, PlatformServices, Watch};
use session::{Candidate, HubSession, NextDialog};
pub use store::{HubStore, SavedHub};
pub use terminal::TerminalRequest;
use terminal::Terminals;
pub use views::MIN_WIDTH;
use views::long_list::LongList;

pub struct DesktopShell {
    state: DesktopState,
    inputs: Inputs,
    /// While a form is open.
    form_inputs: Option<FormInputs>,
    forms_opened: u64,
    /// The form the Hub has not answered yet, and what to say when it worked.
    sent_form: Option<(u64, String)>,
    next_dialog: Option<NextDialog>,
    font: SharedString,
    /// Holds the keyboard when nothing else does, so that the shortcuts always work.
    focus: FocusHandle,
    dialog_focus: FocusHandle,
    cancel_focus: FocusHandle,
    palette_scroll: UniformListScrollHandle,
    logs_list: LongList,
    audit_list: LongList,
    remote: Entity<RemoteScreen>,
    /// While somebody watches a recording.
    player: Option<Entity<RecordingPlayer>>,
    terminals: Terminals,
    service_log_list: LongList,
    docker: DockerUi,
    /// The Hub on screen.
    session: Option<HubSession>,
    /// How `session` was set up, so that editing the connection can keep the token.
    session_config: Option<LiveHubConfig>,
    /// A Hub from the connection form that has not answered yet.
    candidate: Option<Candidate>,
    sessions_started: u64,
    store: Option<HubStore>,
    version: String,
    appearance: Appearance,
    /// How wide the page between the sidebar and the edge of the window is.
    page_width: f32,
    map_scroll: ScrollHandle,
    log_redraw_cooling: bool,
    log_redraw_dirty: bool,
    #[cfg(target_family = "wasm")]
    web: web::WebShell,
    _subscriptions: Vec<Subscription>,
    _fresh_times: Task<()>,
}

impl DesktopShell {
    /// A shell without a Hub.
    pub fn new(state: DesktopState, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        let mut subscriptions = vec![
            cx.on_focus_lost(window, |_, window, cx| {
                // Later, because the window is still being drawn here. A form that went to its
                // next step has the keyboard by then.
                let lost = window.focused(cx);
                cx.defer_in(window, move |shell, window, cx| {
                    let now = window.focused(cx);
                    if now.is_none() || now == lost {
                        shell.focus_page(window, cx);
                    }
                });
            }),
            cx.observe_window_appearance(window, |shell, window, cx| {
                shell.follow_appearance(window);
                cx.notify();
            }),
            Self::return_to_terminal(&focus, window, cx),
        ];
        let inputs = Inputs::new(&state, &mut subscriptions, cx);
        let remote = Self::new_remote_screen(&mut subscriptions, window, cx);
        let docker = DockerUi::new(&mut subscriptions, cx);
        #[cfg(not(any(target_os = "macos", target_os = "windows", target_family = "wasm")))]
        cx.defer_in(window, |shell, _, cx| {
            if let Some(family) = resolve_ui_font(cx) {
                shell.font = family;
                cx.notify();
            }
        });
        let shell = Self {
            state,
            inputs,
            form_inputs: None,
            forms_opened: 0,
            sent_form: None,
            next_dialog: None,
            font: ui_font(cx),
            focus,
            dialog_focus: cx.focus_handle(),
            cancel_focus: cx.focus_handle(),
            palette_scroll: UniformListScrollHandle::new(),
            logs_list: LongList::new(),
            audit_list: LongList::new(),
            remote,
            player: None,
            terminals: Terminals::default(),
            service_log_list: LongList::new(),
            docker,
            session: None,
            session_config: None,
            candidate: None,
            sessions_started: 0,
            store: None,
            version: env!("CARGO_PKG_VERSION").to_owned(),
            appearance: Appearance::default(),
            page_width: 0.0,
            map_scroll: ScrollHandle::new(),
            log_redraw_cooling: false,
            log_redraw_dirty: false,
            #[cfg(target_family = "wasm")]
            web: web::WebShell::new(cx),
            _subscriptions: subscriptions,
            _fresh_times: Self::keep_times_fresh(cx),
        };
        shell.follow_appearance(window);
        shell
    }

    pub fn with_live_hub(
        state: DesktopState,
        config: LiveHubConfig,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut shell = Self::new(state, window, cx);
        shell.connect_to(config, cx);
        shell
    }

    /// Mounts the shell on any [`PlatformServices`], such as a stand-in for a Hub in a test.
    pub fn with_services(
        state: DesktopState,
        services: Arc<dyn PlatformServices>,
        updates: mpsc::UnboundedReceiver<HubUpdate>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut shell = Self::new(state, window, cx);
        shell.session = Some(shell.listen_to(services, updates, cx));
        shell
    }

    pub fn state(&self) -> &DesktopState {
        &self.state
    }

    pub fn update_state(&mut self, update: impl FnOnce(&mut DesktopState), cx: &mut Context<Self>) {
        update(&mut self.state);
        cx.notify();
    }

    pub(crate) fn select_page(&mut self, page: Page, cx: &mut Context<Self>) {
        self.state.select_page(page);
        // The page itself is asked for, not the device that was open on it.
        match page {
            Page::Files => self.reload_files(),
            Page::Devices => self.state.device_view = None,
            _ => {}
        }
        cx.notify();
    }

    /// A page shortcut. It does nothing behind a dialog.
    fn show_page(&mut self, page: Page, cx: &mut Context<Self>) {
        if self.state.dialog.is_none() {
            self.state.palette.close();
            self.select_page(page, cx);
        }
    }

    /// Opens a device on the Devices page. Every device name in the app leads here.
    pub(crate) fn open_device(&mut self, asset_id: &str, cx: &mut Context<Self>) {
        self.state.select_page(Page::Devices);
        self.state.device_view = None;
        self.state.select_node(Some(asset_id.to_owned()));
        cx.notify();
    }

    /// Opens the logs with only the lines of one device.
    pub(crate) fn open_logs_of(&mut self, device: Target, cx: &mut Context<Self>) {
        self.state.access.logs.set_device(Some(device));
        self.select_page(Page::Logs, cx);
    }

    /// Copies `text` and says so in a word, such as "Copied the command."
    pub(crate) fn copy(&mut self, text: String, what: &str, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        self.notify_person(ToastLevel::Info, format!("Copied {what}."), cx);
    }

    pub(crate) fn open_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.state.dialog.is_some() {
            return;
        }
        self.palette_event(PaletteUiEvent::Open, window, cx);
        self.inputs.palette.update(cx, |input, cx| {
            input.set_text("", cx);
            input.focus(window, cx);
        });
    }

    pub(crate) fn palette_event(
        &mut self,
        event: PaletteUiEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let was_open = self.state.palette.open;
        match self.state.palette_event(event) {
            Some(PaletteTarget::Page(page)) => self.select_page(page, cx),
            Some(PaletteTarget::Device(asset_id)) => self.open_device(&asset_id, cx),
            None => {}
        }
        if self.state.palette.open {
            self.palette_scroll.scroll_to_item(
                views::palette::scroll_index(&self.state),
                ScrollStrategy::Nearest,
            );
        } else if was_open {
            window.focus(&self.focus, cx);
        }
        cx.notify();
    }

    fn toggle_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.state.palette.open {
            self.palette_event(PaletteUiEvent::Close, window, cx);
        } else {
            self.open_palette(window, cx);
        }
    }

    fn move_in_palette(&mut self, by: isize, window: &mut Window, cx: &mut Context<Self>) {
        self.palette_event(PaletteUiEvent::MoveSelection(by), window, cx);
    }

    /// Enter in the palette opens the marked entry.
    fn confirm_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let chosen = self.state.palette.chosen();
        if let Some(target) = chosen.map(|entry| entry.target.clone()) {
            self.palette_event(PaletteUiEvent::Select(target), window, cx);
        }
    }

    /// Opens a dialog and moves the keyboard into it.
    pub(crate) fn open_dialog(
        &mut self,
        dialog: Dialog,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let first = match dialog {
            // Enter must not carry out something a person has not read yet.
            Dialog::Confirm(_) | Dialog::File(_) => &self.cancel_focus,
            Dialog::Connection | Dialog::Form(_) | Dialog::Docker(_) | Dialog::Incident(_) => {
                &self.dialog_focus
            }
        };
        window.focus(first, cx);
        self.state.dialog = Some(dialog);
        cx.notify();
    }

    /// A form that was sent stays until the Hub has answered: the answer may hold a key that is
    /// shown only once.
    pub(crate) fn close_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.state.form_mut().is_some_and(|form| form.sending) || self.incident_is_sent() {
            return;
        }
        self.docker.close_form();
        if self.state.dialog.take() == Some(Dialog::Connection) {
            self.cancel_connect(cx);
        }
        self.form_inputs = None;
        window.focus(&self.focus, cx);
        cx.notify();
    }

    /// Escape: closes whatever is on top.
    fn dismiss(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.state.palette.open {
            self.palette_event(PaletteUiEvent::Close, window, cx);
        } else if self.state.dialog.is_some() {
            if !self.close_form_list(window, cx) {
                self.close_dialog(window, cx);
            }
        } else {
            self.close_panel(cx);
            self.close_player(window, cx);
            window.focus(&self.focus, cx);
        }
    }

    /// Closes the detail panel of the page.
    pub(crate) fn close_panel(&mut self, cx: &mut Context<Self>) {
        let infra = &mut self.state.infra;
        match self.state.active_page {
            Page::Devices if self.state.device_view.is_some() => self.close_device_view(cx),
            Page::Devices => self.state.selected_asset_id = None,
            Page::Files => self.state.access.files.choose(None),
            Page::Topology => infra.selected_topology_node_id = None,
            Page::Services => infra.selected_service_id = None,
            Page::Groups => infra.selected_group_id = None,
            Page::Containers => return self.close_docker_panel(cx),
            Page::Alerts => {
                self.state.automation.show_alert_rules = false;
                return self.choose_incident(None, cx);
            }
            Page::Actions => self.state.automation.selected_action_id = None,
            Page::Schedules => self.state.automation.selected_schedule_id = None,
            // Escape does not close a screen that is open.
            Page::RemoteView if !self.remote.read(cx).is_open() => self.leave_screen(cx),
            _ => {}
        }
        cx.notify();
    }

    /// Tab and Shift-Tab. A dialog keeps the keyboard inside.
    fn move_focus(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.state.palette.open {
            return;
        }
        if forward {
            window.focus_next(cx);
        } else {
            window.focus_prev(cx);
        }
        if self.state.dialog.is_some() && !self.dialog_focus.contains_focused(window, cx) {
            window.focus(&self.dialog_focus, cx);
            window.focus_next(cx);
        }
        labtether_ui_kit::select_focused_text(window, cx);
    }

    fn focus_filter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // What a person types now belongs to what is on top, not to the page behind it.
        if self.state.dialog.is_some() || self.state.palette.open {
            return;
        }
        let input = match self.state.active_page {
            Page::Devices if self.state.open_view().is_some() => &self.inputs.device_part_filter,
            Page::Devices => &self.inputs.devices_filter,
            Page::Services => &self.inputs.services_filter,
            Page::Files => &self.inputs.files_filter,
            Page::Logs => &self.inputs.logs_filter,
            Page::Containers if self.state.infra.docker.log.is_some() => &self.docker.search,
            _ => return,
        };
        input.update(cx, |input, cx| input.focus(window, cx));
    }
}

#[cfg(test)]
mod tests;
