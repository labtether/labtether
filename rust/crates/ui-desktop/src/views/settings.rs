//! Settings: the Hub, its connections to other servers, where alerts go, the agent updates and
//! the shortcuts.

use gpui::{
    Context, Div, ParentElement, StatefulInteractiveElement, Styled, div, prelude::FluentBuilder,
    px,
};
use labtether_ui_kit::{
    ButtonKind, TextStyles, key_value, note, quiet_button, secondary_button, section,
    section_title, segment, segments, sheet, small,
};

use labtether_ui_state::{HubAction, Target, hub_name};

use super::parts::{connection_words, hub_button, not_set_up, on_click};
use super::security::encryption_words;
use super::{PageView, Ui, agent_updates, channels};
use crate::DesktopShell;
use crate::appearance::{Appearance, FOLLOWS_SYSTEM};
use crate::keybindings::shortcut_list;

/// Two blocks fit beside each other from here on.
const TWO_BLOCKS: f32 = 760.0;

pub(super) fn render(ui: &Ui, cx: &Context<DesktopShell>) -> PageView {
    PageView::new(
        column()
            .child(section(
                section_title("Hub connection").children(hub_buttons(ui, cx)),
                hub(ui, cx),
            ))
            .children(super::connections::list(ui, cx))
            .children(super::consoles::list(ui, cx))
            .children(super::tailscale::settings_section(ui, cx))
            .children(channels::sections(ui, cx))
            .children(agent_updates::settings_section(ui, cx))
            .child(this_app(ui, cx)),
    )
}

fn column() -> Div {
    div().flex().flex_col().flex_none().gap(px(28.0))
}

/// What is about this app and not about the Hub.
fn this_app(ui: &Ui, cx: &Context<DesktopShell>) -> Div {
    let updates = ui.state.admin.agent_updates.as_ref();
    let hub_version = updates.map(|updates| updates.hub_version.clone());
    let look = section(section_title("Appearance"), appearance(ui, cx));
    let about = section(
        section_title("About"),
        facts()
            .children(hub_version.map(|version| key_value("Hub version", version)))
            .child(key_value("App version", ui.version.to_owned())),
    );
    let keys = section(section_title("Keyboard shortcuts"), shortcuts(cx));
    if ui.page_width < TWO_BLOCKS {
        return column().child(look).child(keys).child(about);
    }
    let half = || column().flex_1().min_w(px(0.0));
    div()
        .flex()
        .flex_none()
        .flex_row()
        .items_start()
        .gap(px(24.0))
        .child(half().child(look).child(about))
        .child(half().child(keys))
}

fn facts() -> Div {
    sheet().px(px(16.0)).py(px(10.0))
}

fn appearance(ui: &Ui, cx: &Context<DesktopShell>) -> Div {
    let chosen = match ui.appearance {
        // Where the system says nothing the app is dark.
        Appearance::System if !FOLLOWS_SYSTEM => Appearance::Dark,
        chosen => chosen,
    };
    let choices = Appearance::CHOICES.iter().map(|&choice| {
        let id = format!("appearance-{}", choice.word());
        segment(id, choice.label(), choice == chosen)
            .on_click(on_click(cx, move |shell, window, cx| {
                shell.choose_appearance(choice, window, cx)
            }))
    });
    facts().child(
        div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .child(div().text_body().child("Theme"))
            .child(segments().children(choices)),
    )
}

fn hub(ui: &Ui, cx: &Context<DesktopShell>) -> Div {
    let state = ui.state;
    if !state.has_hub() {
        return sheet().child(not_set_up(cx));
    }
    let (_, status) = connection_words(state, ui.clock);
    let token = match (&state.settings.username, state.settings.has_token) {
        (Some(_), _) => None,
        (None, true) => Some("Set"),
        (None, false) => Some("Not set"),
    };
    facts()
        .child(key_value("Hub address", state.settings.hub_url.clone()))
        .child(key_value("Status", status))
        .children(
            state
                .signed_in_as
                .clone()
                .map(|who| key_value("Signed in as", who)),
        )
        .children(token.map(|token| key_value("API token", token)))
        .children(
            state
                .admin
                .security_posture
                .as_ref()
                .map(|posture| key_value("Encryption", encryption_words(posture))),
        )
        .children(
            state
                .admin
                .ca_fingerprint
                .clone()
                .map(|fingerprint| ca_fingerprint(fingerprint, cx)),
        )
        .when(state.settings.from_environment, |sheet| {
            sheet.child(note("Set by LABTETHER_HUB_URL on this computer.").px(px(0.0)))
        })
}

/// What can be done about the connection, in the place where every section has its buttons.
fn hub_buttons(ui: &Ui, cx: &Context<DesktopShell>) -> Option<Div> {
    let settings = &ui.state.settings;
    if !ui.state.has_hub() {
        return None;
    }
    // In a browser it is the Hub that sent the page.
    let may_edit = !settings.from_environment && !cfg!(target_family = "wasm");
    let edit = may_edit.then(|| {
        small(secondary_button("edit-connection", "Edit"))
            .on_click(on_click(cx, |shell, window, cx| {
                shell.edit_connection(window, cx)
            }))
    });
    let reconnect = small(secondary_button("reconnect-button", "Reconnect"))
        .on_click(on_click(cx, |shell, _, cx| shell.refresh(cx)));
    let sign_out = settings.username.as_ref().and_then(|_| {
        let hub = HubAction::SignOut(Target::new("", hub_name(&settings.hub_url)));
        hub_button(ui, "sign-out", hub, ButtonKind::Secondary, cx)
    });
    Some(
        div()
            .flex()
            .flex_none()
            .flex_row()
            .gap(px(8.0))
            .children(edit)
            .child(reconnect)
            .children(sign_out),
    )
}

/// The agent and the mobile app ask for this, to be sure that they talk to this Hub.
fn ca_fingerprint(fingerprint: String, cx: &Context<DesktopShell>) -> Div {
    let copied = fingerprint.clone();
    key_value(
        "CA fingerprint",
        div()
            .flex()
            .flex_row()
            .items_start()
            .gap(px(8.0))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .pt(px(1.0))
                    .text_mono()
                    .child(fingerprint),
            )
            .child(
                small(quiet_button("copy-ca-fingerprint", "Copy"))
                    .mt(px(-4.0))
                    .on_click(on_click(cx, move |shell, _, cx| {
                        shell.copy(copied.clone(), "the CA fingerprint", cx);
                    })),
            ),
    )
}

fn shortcuts(cx: &Context<DesktopShell>) -> Div {
    let rows = shortcut_list(cx).into_iter();
    facts().children(rows.map(|(what, keys)| key_value(what, keys)))
}
