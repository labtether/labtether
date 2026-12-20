//! Dashboard view: fleet summary counts, Hub connection status, and recent active alerts.

use gpui::{
    ClickEvent, Context, Div, FontWeight, InteractiveElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, div, px,
};
use labtether_ui_kit::{DARK_PALETTE, action_button, metric_cell, status_badge, to_gpui_rgb};
use labtether_ui_state::{ConnectionState, DesktopState};

use crate::DesktopShell;
use crate::views::{connection_status_color, connection_status_label, format_unix_timestamp};

const MAX_RECENT_ALERTS: usize = 5;

pub(crate) fn render(state: &DesktopState, cx: &Context<DesktopShell>) -> Div {
    let palette = DARK_PALETTE;
    let counts = state.fleet_counts();
    let status_label = connection_status_label(&state.connection);
    let status_color = connection_status_color(&state.connection);
    let hub_endpoint = if state.settings.hub_url.is_empty() {
        SharedString::from("Not configured")
    } else {
        SharedString::from(state.settings.hub_url.as_str())
    };

    let mut hub_details = div()
        .flex()
        .flex_col()
        .gap(px(4.0))
        .child(
            div()
                .text_xs()
                .text_color(to_gpui_rgb(palette.text_secondary))
                .child("Hub"),
        )
        .child(
            div()
                .text_sm()
                .font_weight(FontWeight::MEDIUM)
                .text_color(to_gpui_rgb(palette.text_primary))
                .child(hub_endpoint),
        );
    if let ConnectionState::Reconnecting { reason, .. } = &state.connection
        && !reason.trim().is_empty()
    {
        hub_details = hub_details.child(
            div()
                .text_xs()
                .text_color(to_gpui_rgb(palette.status_warn))
                .child(SharedString::from(reason.as_str())),
        );
    }

    let connection_row = div()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .p(px(16.0))
        .gap(px(12.0))
        .rounded(px(6.0))
        .border_1()
        .border_color(to_gpui_rgb(palette.border))
        .bg(to_gpui_rgb(palette.panel))
        .child(hub_details)
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(12.0))
                .child(status_badge(status_label, status_color))
                .child(
                    action_button("reconnect-button", "Reconnect")
                        .debug_selector(|| "reconnect-button".to_owned())
                        .on_click(cx.listener(|shell, _event: &ClickEvent, _window, cx| {
                            shell.request_reconnect(cx);
                        })),
                ),
        );

    let recent_alerts = state.unacknowledged_alerts();
    let mut alerts_panel = div()
        .flex()
        .flex_col()
        .p(px(16.0))
        .gap(px(10.0))
        .rounded(px(6.0))
        .border_1()
        .border_color(to_gpui_rgb(palette.border))
        .bg(to_gpui_rgb(palette.panel))
        .child(
            div()
                .text_base()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(to_gpui_rgb(palette.text_primary))
                .child("Active Alerts"),
        );

    if recent_alerts.is_empty() {
        alerts_panel = alerts_panel.child(
            div()
                .text_sm()
                .text_color(to_gpui_rgb(palette.text_secondary))
                .child("No active alerts"),
        );
    } else {
        alerts_panel = alerts_panel.children(
            recent_alerts
                .into_iter()
                .take(MAX_RECENT_ALERTS)
                .map(|alert| {
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .p(px(10.0))
                        .gap(px(12.0))
                        .rounded(px(4.0))
                        .border_1()
                        .border_color(to_gpui_rgb(palette.border))
                        .bg(to_gpui_rgb(palette.canvas))
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(2.0))
                                .child(
                                    div()
                                        .text_sm()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(to_gpui_rgb(palette.text_primary))
                                        .child(SharedString::from(alert.asset_name.as_str())),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(to_gpui_rgb(palette.text_secondary))
                                        .child(SharedString::from(alert.summary.as_str())),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(10.0))
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(to_gpui_rgb(palette.text_secondary))
                                        .child(format_unix_timestamp(alert.updated_unix)),
                                )
                                .child(status_badge("Active", palette.status_error)),
                        )
                }),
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
                .child("Dashboard"),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .gap(px(12.0))
                .child(metric_cell("Online", counts.online.to_string()))
                .child(metric_cell("Degraded", counts.degraded.to_string()))
                .child(metric_cell("Offline", counts.offline.to_string()))
                .child(metric_cell(
                    "Active Alerts",
                    counts.active_alerts.to_string(),
                )),
        )
        .child(connection_row)
        .child(alerts_panel)
}
