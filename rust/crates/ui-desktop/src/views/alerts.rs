//! Alerts view: active alerts list, acknowledged filter toggle, and Acknowledge action.

use gpui::{
    ClickEvent, Context, Div, FontWeight, InteractiveElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, div, px,
};
use labtether_ui_kit::{DARK_PALETTE, action_button, status_badge, to_gpui_rgb};
use labtether_ui_state::{AlertSummary, DesktopState};

use crate::DesktopShell;
use crate::views::format_unix_timestamp;

pub(crate) fn render(state: &DesktopState, cx: &Context<DesktopShell>) -> Div {
    let palette = DARK_PALETTE;
    let toggle_label = if state.show_acknowledged_alerts {
        "Hide acknowledged"
    } else {
        "Show acknowledged"
    };
    let alerts = state.active_alerts();

    let mut list = div().flex().flex_col().gap(px(8.0));
    if alerts.is_empty() {
        list = list.child(
            div()
                .p(px(16.0))
                .rounded(px(6.0))
                .border_1()
                .border_color(to_gpui_rgb(palette.border))
                .bg(to_gpui_rgb(palette.panel))
                .text_sm()
                .text_color(to_gpui_rgb(palette.text_secondary))
                .child("No active alerts"),
        );
    } else {
        list = list.children(
            alerts
                .into_iter()
                .enumerate()
                .map(|(idx, alert)| render_alert_row(idx, alert, cx)),
        );
    }

    div()
        .flex()
        .flex_col()
        .flex_1()
        .gap(px(16.0))
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(12.0))
                .child(
                    div()
                        .text_xl()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(to_gpui_rgb(palette.text_primary))
                        .child("Alerts"),
                )
                .child(
                    action_button("toggle-acknowledged-alerts", toggle_label)
                        .debug_selector(|| "toggle-acknowledged-alerts".to_owned())
                        .on_click(cx.listener(|shell, _event: &ClickEvent, _window, cx| {
                            shell.toggle_show_acknowledged(cx);
                        })),
                ),
        )
        .child(list)
}

fn render_alert_row(idx: usize, alert: &AlertSummary, cx: &Context<DesktopShell>) -> Div {
    let palette = DARK_PALETTE;
    let (badge_label, badge_color) = if alert.acknowledged {
        ("Acknowledged", palette.text_secondary)
    } else {
        ("Active", palette.status_error)
    };
    let meta = format!(
        "{} | {}",
        alert.asset_id,
        format_unix_timestamp(alert.updated_unix)
    );

    let mut row = div()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .p(px(14.0))
        .gap(px(12.0))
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
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(8.0))
                        .child(
                            div()
                                .text_sm()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(to_gpui_rgb(palette.text_primary))
                                .child(SharedString::from(alert.asset_name.as_str())),
                        )
                        .child(status_badge(badge_label, badge_color)),
                )
                .child(
                    div()
                        .text_sm()
                        .text_color(to_gpui_rgb(palette.text_primary))
                        .child(SharedString::from(alert.summary.as_str())),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(to_gpui_rgb(palette.text_secondary))
                        .child(meta),
                ),
        );

    if !alert.acknowledged {
        let click_id = alert.asset_id.clone();
        let selector_id = alert.asset_id.clone();
        let button_id = SharedString::from(format!("ack-alert-{idx}-{}", alert.asset_id));
        row = row.child(
            action_button(button_id, "Acknowledge")
                .debug_selector(move || format!("ack-alert-{selector_id}"))
                .on_click(cx.listener(move |shell, _event: &ClickEvent, _window, cx| {
                    shell.acknowledge_alert(&click_id, cx);
                })),
        );
    }

    row
}
