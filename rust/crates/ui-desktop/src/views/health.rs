//! Health view: Passing, Failing, and Avg Latency metrics plus synthetic check rows.

use gpui::{
    Context, Div, FontWeight, InteractiveElement, ParentElement, SharedString, Styled, div, px,
};
use labtether_ui_kit::{DARK_PALETTE, Rgb, metric_cell, status_badge, to_gpui_rgb};
use labtether_ui_state::{AutomationUiEvent, AutomationUiState, HealthCheckItem, HealthStatus};

pub(crate) fn render<V: 'static>(
    state: &AutomationUiState,
    _cx: &Context<V>,
    _on_event: fn(&mut V, AutomationUiEvent, &mut Context<V>),
) -> Div {
    let palette = DARK_PALETTE;
    let summary = state.health_summary();
    let mut list = div().flex().flex_col().gap(px(8.0));

    if state.health_checks.is_empty() {
        list = list.child(
            div()
                .p(px(16.0))
                .rounded(px(6.0))
                .border_1()
                .border_color(to_gpui_rgb(palette.border))
                .bg(to_gpui_rgb(palette.panel))
                .text_sm()
                .text_color(to_gpui_rgb(palette.text_secondary))
                .child("No health checks"),
        );
    } else {
        list = list.children(
            state
                .health_checks
                .iter()
                .enumerate()
                .map(|(idx, check)| render_check_row(idx, check)),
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
                .child("Health"),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .gap(px(12.0))
                .child(metric_cell("Passing", summary.passing.to_string()))
                .child(metric_cell("Failing", summary.failing.to_string()))
                .child(metric_cell("Avg Latency", summary.avg_latency_label())),
        )
        .child(list)
}

fn render_check_row(idx: usize, check: &HealthCheckItem) -> impl gpui::IntoElement {
    let palette = DARK_PALETTE;
    let meta = match check.last_checked_at.as_deref() {
        Some(ts) if !ts.trim().is_empty() => format!("{} | Checked: {ts}", check.target),
        _ => check.target.clone(),
    };
    let selector_id = check.id.clone();
    let row_id = SharedString::from(format!("health-check-row-{idx}-{}", check.id));

    div()
        .id(row_id)
        .debug_selector(move || format!("health-check-row-{selector_id}"))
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
                                .child(SharedString::from(check.name.as_str())),
                        )
                        .child(status_badge(
                            check.status.label(),
                            health_status_color(check.status),
                        )),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(to_gpui_rgb(palette.text_secondary))
                        .child(meta),
                ),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(20.0))
                .child(metric_field("Latency", check.latency_label()))
                .child(metric_field("Uptime", check.uptime_label())),
        )
}

fn metric_field(label: &'static str, value: String) -> Div {
    let palette = DARK_PALETTE;
    div()
        .flex()
        .flex_col()
        .gap(px(2.0))
        .child(
            div()
                .text_xs()
                .text_color(to_gpui_rgb(palette.text_secondary))
                .child(label),
        )
        .child(
            div()
                .text_sm()
                .font_weight(FontWeight::MEDIUM)
                .text_color(to_gpui_rgb(palette.text_primary))
                .child(value),
        )
}

fn health_status_color(status: HealthStatus) -> Rgb {
    match status {
        HealthStatus::Healthy => DARK_PALETTE.status_online,
        HealthStatus::Degraded => DARK_PALETTE.status_warn,
        HealthStatus::Down => DARK_PALETTE.status_error,
    }
}
