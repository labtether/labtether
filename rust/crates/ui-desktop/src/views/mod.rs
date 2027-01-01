//! The pages, and the frame around them.
//!
//! A page is one function, `render(ui, cx) -> PageView`. The frame draws the title, the
//! toolbar, the scrolling body and the detail panel, so that every page looks the same.

mod actions;
mod add_device;
mod agent_updates;
mod alert_rules;
mod alerts;
mod audit_connections;
mod audit_docker;
mod audit_log;
mod audit_records;
mod audit_sign_in;
mod audit_updates;
mod audit_words;
mod channel_form;
mod channels;
mod connect_form;
mod connected_devices;
mod connections;
mod consoles;
mod containers;
mod dashboard;
mod device_charts;
mod device_lists;
mod device_packages;
mod device_rows;
mod device_services;
mod device_view;
mod devices;
mod dialogs;
mod docker;
mod file_words;
mod files;
mod fleet_map;
mod form_lists;
mod forms;
mod frame;
mod groups;
mod heading;
mod health;
mod incident_dialog;
mod incident_words;
mod incidents;
mod logo_row;
mod logs;
pub(crate) mod long_list;
mod map_layout;
mod measured;
pub(crate) mod palette;
mod parts;
mod record_buttons;
mod record_forms;
pub(crate) mod recording_words;
mod recordings;
mod remote_view;
mod runs;
mod schedules;
mod security;
mod services;
mod settings;
mod sidebar;
mod sign_in_forms;
mod sign_in_sections;
mod tailscale;
mod terminal;
mod topology;
mod users;
#[cfg(target_family = "wasm")]
mod web_sign_in;
mod webhooks;
mod words;

use gpui::{AnyElement, Context, Div, Entity, IntoElement, ScrollHandle, SharedString};
use labtether_ui_state::{DesktopState, Page};
use long_list::LongList;

pub use frame::MIN_WIDTH;

use crate::DesktopShell;
use crate::appearance::Appearance;
use crate::clock::Clock;
use crate::docker::DockerUi;
use crate::form_dialog::FormInputs;
use crate::inputs::Inputs;
use crate::recording_player::RecordingPlayer;
use crate::remote_view::RemoteScreen;
use crate::terminal::Terminals;

/// What a page may read while it draws.
pub(crate) struct Ui<'a> {
    pub state: &'a DesktopState,
    pub inputs: &'a Inputs,
    pub form_inputs: Option<&'a FormInputs>,
    pub logs_list: &'a LongList,
    pub audit_list: &'a LongList,
    pub remote: &'a Entity<RemoteScreen>,
    pub player: Option<&'a Entity<RecordingPlayer>>,
    pub terminals: &'a Terminals,
    pub service_log_list: &'a LongList,
    pub docker: &'a DockerUi,
    pub clock: &'a Clock,
    pub version: &'a str,
    pub appearance: Appearance,
    /// How wide the page is, with its panel.
    pub page_width: f32,
    pub map_scroll: &'a ScrollHandle,
}

/// The parts of a page.
pub(crate) struct PageView {
    /// Right of the title: at most one primary button.
    pub actions: Vec<AnyElement>,
    /// Filters, above the body. They stay in place while the body scrolls.
    pub toolbar: Option<AnyElement>,
    pub body: AnyElement,
    /// The body is as high as the page and scrolls by itself.
    pub fills: bool,
    /// The page is as wide as the window lets it be.
    pub is_wide: bool,
    /// Details of the chosen item. The key starts the panel at the top again when it changes.
    pub panel: Option<(SharedString, AnyElement)>,
    /// Takes the place of the page's title.
    pub heading: Option<Div>,
}

impl PageView {
    pub fn new(body: impl IntoElement) -> Self {
        Self {
            actions: Vec::new(),
            toolbar: None,
            body: body.into_any_element(),
            fills: false,
            is_wide: false,
            panel: None,
            heading: None,
        }
    }

    fn filling(body: impl IntoElement) -> Self {
        Self {
            fills: true,
            ..Self::new(body)
        }
    }

    pub fn action(mut self, action: impl IntoElement) -> Self {
        self.actions.push(action.into_any_element());
        self
    }

    pub fn toolbar(mut self, toolbar: impl IntoElement) -> Self {
        self.toolbar = Some(toolbar.into_any_element());
        self
    }

    fn toolbar_if(self, toolbar: Option<impl IntoElement>) -> Self {
        match toolbar {
            Some(toolbar) => self.toolbar(toolbar),
            None => self,
        }
    }

    pub fn panel(mut self, key: impl Into<SharedString>, panel: Option<impl IntoElement>) -> Self {
        self.panel = panel.map(|panel| (key.into(), panel.into_any_element()));
        self
    }
}

fn render_page(ui: &Ui, cx: &Context<DesktopShell>) -> PageView {
    match ui.state.active_page {
        Page::Dashboard => dashboard::render(ui, cx),
        Page::Devices => devices::render(ui, cx),
        Page::Topology => topology::render(ui, cx),
        Page::Services => services::render(ui, cx),
        Page::Containers => containers::render(ui, cx),
        Page::Terminal => terminal::render(ui, cx),
        Page::Files => files::render(ui, cx),
        Page::RemoteView => remote_view::render(ui, cx),
        Page::Logs => logs::render(ui, cx),
        Page::Alerts => alerts::render(ui, cx),
        Page::Actions => actions::render(ui, cx),
        Page::Webhooks => webhooks::render(ui, cx),
        Page::Schedules => schedules::render(ui, cx),
        Page::Groups => groups::render(ui, cx),
        Page::Health => health::render(ui, cx),
        Page::Users => users::render(ui, cx),
        Page::Security => security::render(ui, cx),
        Page::AuditLog => audit_log::render(ui, cx),
        Page::Settings => settings::render(ui, cx),
    }
}
