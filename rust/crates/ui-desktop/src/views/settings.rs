//! Settings view: Hub URL, token status, validation state, and connection controls.

use gpui::{
    ClickEvent, Context, Div, FontWeight, InteractiveElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, div, px,
};
use labtether_ui_kit::{DARK_PALETTE, action_button, status_badge, to_gpui_rgb};
use labtether_ui_state::{ConnectionState, DesktopState};

use crate::DesktopShell;
use crate::views::{connection_status_color, connection_status_label};

pub(crate) fn render(state: &DesktopState, cx: &Context<DesktopShell>) -> Div {
    let palette = DARK_PALETTE;
    let hub_url = if state.settings.hub_url.is_empty() {
        SharedString::from("Not configured")
    } else {
        SharedString::from(state.settings.hub_url.as_str())
    };
    let (token_label, token_color) = if state.settings.has_token {
        ("Configured", palette.status_online)
    } else {
        ("Not set", palette.status_warn)
    };
    let status_label = connection_status_label(&state.connection);
    let status_color = connection_status_color(&state.connection);

    let mut validation_row = div().flex().flex_col().gap(px(4.0)).child(
        div()
            .text_xs()
            .text_color(to_gpui_rgb(palette.text_secondary))
            .child("Validation"),
    );

    if let Some(err) = &state.settings.validation_error {
        validation_row = validation_row.child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(10.0))
                .child(status_badge("Invalid", palette.status_error))
                .child(
                    div()
                        .text_sm()
                        .text_color(to_gpui_rgb(palette.status_error))
                        .child(SharedString::from(err.as_str())),
                ),
        );
    } else if !state.settings.hub_url.is_empty() {
        validation_row = validation_row.child(
            div()
                .flex()
                .flex_row()
                .child(status_badge("Valid", palette.status_online)),
        );
    } else {
        validation_row = validation_row.child(
            div()
                .flex()
                .flex_row()
                .child(status_badge("Not configured", palette.text_secondary)),
        );
    }

    let mut connection_info = div()
        .flex()
        .flex_col()
        .gap(px(4.0))
        .child(
            div()
                .text_xs()
                .text_color(to_gpui_rgb(palette.text_secondary))
                .child("Connection"),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .child(status_badge(status_label, status_color)),
        );
    if let ConnectionState::Reconnecting { reason, .. } = &state.connection
        && !reason.trim().is_empty()
    {
        connection_info = connection_info.child(
            div()
                .text_xs()
                .text_color(to_gpui_rgb(palette.status_warn))
                .child(SharedString::from(reason.as_str())),
        );
    }

    div()
        .flex()
        .flex_col()
        .flex_1()
        .gap(px(16.0))
        .child(
            div()
                .text_xl()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(to_gpui_rgb(palette.text_primary))
                .child("Settings"),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .p(px(16.0))
                .gap(px(14.0))
                .rounded(px(6.0))
                .border_1()
                .border_color(to_gpui_rgb(palette.border))
                .bg(to_gpui_rgb(palette.panel))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(4.0))
                        .child(
                            div()
                                .text_xs()
                                .text_color(to_gpui_rgb(palette.text_secondary))
                                .child("Hub URL"),
                        )
                        .child(
                            div()
                                .text_sm()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(to_gpui_rgb(palette.text_primary))
                                .child(hub_url),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(4.0))
                        .child(
                            div()
                                .text_xs()
                                .text_color(to_gpui_rgb(palette.text_secondary))
                                .child("API Token"),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .child(status_badge(token_label, token_color)),
                        ),
                )
                .child(validation_row)
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap(px(12.0))
                        .child(connection_info)
                        .child(
                            action_button("reconnect-button", "Reconnect")
                                .debug_selector(|| "reconnect-button".to_owned())
                                .on_click(cx.listener(
                                    |shell, _event: &ClickEvent, _window, cx| {
                                        shell.request_reconnect(cx);
                                    },
                                )),
                        ),
                ),
        )
}
