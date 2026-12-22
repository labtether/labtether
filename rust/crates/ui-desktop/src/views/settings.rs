//! Settings: the Hub connection and the shortcuts.

use gpui::{Context, Div, ParentElement, StatefulInteractiveElement, Styled, div, px};
use labtether_ui_kit::{key_value, note, secondary_button, section, section_title, sheet, small};

use super::parts::{connection_words, not_set_up, on_click};
use super::security::encryption_words;
use super::{PageView, Ui};
use crate::DesktopShell;

pub(super) fn render(ui: &Ui, cx: &Context<DesktopShell>) -> PageView {
    PageView::new(
        div()
            .flex()
            .flex_col()
            .flex_none()
            .gap(px(28.0))
            .child(section(section_title("Hub connection"), hub(ui, cx)))
            .child(section(section_title("Keyboard shortcuts"), shortcuts()))
            .child(section(
                section_title("About"),
                facts().child(key_value("App version", ui.version.to_owned())),
            )),
    )
}

fn facts() -> Div {
    sheet().px(px(16.0)).py(px(10.0))
}

fn hub(ui: &Ui, cx: &Context<DesktopShell>) -> Div {
    let state = ui.state;
    if !state.has_hub() {
        return sheet().child(not_set_up(cx));
    }
    let (_, status) = connection_words(state, ui.clock);
    let token = if state.settings.has_token {
        "Set"
    } else {
        "Not set"
    };
    let reconnect = small(secondary_button("reconnect-button", "Reconnect"))
        .on_click(on_click(cx, |shell, _, cx| shell.refresh(cx)));
    let sheet = facts()
        .child(key_value("Hub address", state.settings.hub_url.clone()))
        .child(key_value("Status", status))
        .children(
            state
                .signed_in_as
                .clone()
                .map(|who| key_value("Signed in as", who)),
        )
        .child(key_value("API token", token))
        .children(
            state
                .admin
                .security_posture
                .as_ref()
                .map(|posture| key_value("Encryption", encryption_words(posture))),
        );
    if state.settings.from_environment {
        return sheet
            .child(note("Set by LABTETHER_HUB_URL on this computer.").px(px(0.0)))
            .child(div().flex().pt(px(6.0)).child(reconnect));
    }
    sheet.child(
        div()
            .flex()
            .flex_row()
            .gap(px(8.0))
            .pt(px(8.0))
            .child(
                small(secondary_button("edit-connection", "Edit"))
                    .on_click(on_click(cx, |shell, window, cx| {
                        shell.edit_connection(window, cx)
                    })),
            )
            .child(reconnect),
    )
}

fn shortcuts() -> Div {
    let main = if cfg!(target_os = "macos") {
        "\u{2318}"
    } else {
        "Ctrl "
    };
    let rows = [
        ("Search", "K"),
        ("Filter this page", "F"),
        ("Refresh", "R"),
        ("Dashboard", "1"),
        ("Alerts", "2"),
        ("Devices", "3"),
        ("Settings", ","),
    ];
    facts()
        .children(
            rows.into_iter()
                .map(|(what, key)| key_value(what, format!("{main}{key}"))),
        )
        .child(key_value("Close", "Esc"))
}
