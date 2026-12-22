//! The text fields of the app. A field keeps its own text; what a person types is copied to
//! `DesktopState` here.

use gpui::{AppContext, Context, Entity, Subscription};
use labtether_ui_kit::{Icon, TextInput, TextInputEvent};
use labtether_ui_state::{ConnectField, DesktopState, Page, PaletteUiEvent};

use crate::DesktopShell;
use crate::incidents::IncidentInputs;

pub(crate) struct Inputs {
    pub palette: Entity<TextInput>,
    pub devices_filter: Entity<TextInput>,
    pub logs_filter: Entity<TextInput>,
    pub incident_note: Entity<TextInput>,
    /// While a dialog is about an incident.
    pub incident: Option<IncidentInputs>,
    pub hub_address: Entity<TextInput>,
    pub api_token: Entity<TextInput>,
    pub username: Entity<TextInput>,
    pub password: Entity<TextInput>,
    pub certificate: Entity<TextInput>,
}

impl Inputs {
    pub fn new(
        state: &DesktopState,
        subscriptions: &mut Vec<Subscription>,
        cx: &mut Context<DesktopShell>,
    ) -> Self {
        let inputs = Self {
            palette: cx.new(|cx| {
                TextInput::new("palette-input", "Search", cx)
                    .placeholder("Search devices and pages")
                    .leading(Icon::Search)
            }),
            devices_filter: cx.new(|cx| {
                let mut input = TextInput::new("devices-filter", "Filter devices", cx)
                    .placeholder("Filter by name or platform")
                    .leading(Icon::Search);
                input.set_text(state.nodes.filter().query.clone(), cx);
                input
            }),
            logs_filter: cx.new(|cx| {
                let mut input = TextInput::new("logs-filter", "Filter logs", cx)
                    .placeholder("Search messages")
                    .leading(Icon::Search);
                input.set_text(state.access.logs.rows().filter().query.clone(), cx);
                input
            }),
            incident_note: cx
                .new(|cx| TextInput::new("incident-note", "Note", cx).placeholder("Add a note")),
            incident: None,
            hub_address: cx.new(|cx| {
                TextInput::new("hub-address", "Hub address", cx).placeholder("https://hub01:8443")
            }),
            api_token: cx.new(|cx| TextInput::new("api-token", "API token", cx).masked()),
            username: cx.new(|cx| TextInput::new("username", "Name", cx)),
            password: cx.new(|cx| TextInput::new("password", "Password", cx).masked()),
            certificate: cx.new(|cx| {
                TextInput::new("hub-certificate", "CA certificate", cx)
                    .placeholder("File path, or the certificate itself")
            }),
        };
        let mut on_change =
            |input: &Entity<TextInput>,
             run: fn(&mut DesktopShell, String, &mut Context<DesktopShell>)| {
                subscriptions.push(cx.subscribe(input, move |shell, input, event, cx| {
                    let TextInputEvent::Changed = event;
                    let text = input.read(cx).text().to_owned();
                    run(shell, text, cx);
                    cx.notify();
                }));
            };
        on_change(&inputs.palette, |shell, text, _| {
            let nodes = &shell.state.nodes;
            shell
                .state
                .palette
                .apply_event(PaletteUiEvent::SetQuery(text), &Page::ALL, nodes);
            shell.palette_scroll.scroll_to_item(0);
        });
        on_change(&inputs.devices_filter, |shell, text, _| {
            shell.state.search_devices(text);
        });
        on_change(&inputs.logs_filter, |shell, text, _| {
            shell.state.access.logs.set_query(text);
        });
        on_change(&inputs.hub_address, |shell, _, _| {
            shell.clear_connect_error(ConnectField::Address);
        });
        on_change(&inputs.api_token, |shell, _, _| {
            shell.clear_connect_error(ConnectField::Token);
        });
        on_change(&inputs.username, |shell, _, _| {
            shell.clear_connect_error(ConnectField::Username);
        });
        on_change(&inputs.password, |shell, _, _| {
            shell.clear_connect_error(ConnectField::Password);
        });
        on_change(&inputs.certificate, |shell, _, _| {
            shell.clear_connect_error(ConnectField::Certificate);
        });
        inputs
    }
}
