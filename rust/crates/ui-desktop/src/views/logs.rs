//! Logs view: level filters (All/Warn/Error), Pause/Resume, Clear, and structured log rows.

use gpui::{
    ClickEvent, Context, Div, FontWeight, InteractiveElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, div, px,
};
use labtether_ui_kit::{DARK_PALETTE, Rgb, action_button, status_badge, to_gpui_rgb};
use labtether_ui_state::{AccessState, AccessUiEvent, LogLevelFilter, LogRow};

use crate::views::format_unix_timestamp;

pub(crate) fn render<V: 'static>(
    state: &AccessState,
    cx: &Context<V>,
    on_event: fn(&mut V, AccessUiEvent, &mut Context<V>),
) -> Div {
    let palette = DARK_PALETTE;
    let pause_label = if state.logs.paused { "Resume" } else { "Pause" };
    let (stream_label, stream_color) = if state.logs.paused {
        ("Paused", palette.status_warn)
    } else {
        ("Live", palette.status_online)
    };
    let rows = state.logs.filtered_rows();

    let controls = div()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap(px(8.0))
        .children(LogLevelFilter::ALL.into_iter().map(|filter| {
            let active = state.logs.level_filter == filter;
            let key = filter.label().to_ascii_lowercase();
            let selector = format!("logs-filter-{key}");
            let mut button = action_button(SharedString::from(selector.clone()), filter.label())
                .debug_selector(move || selector.clone())
                .on_click(cx.listener(move |view, _event: &ClickEvent, _window, cx| {
                    on_event(view, AccessUiEvent::SetLogLevelFilter(filter), cx);
                }));
            if active {
                button = button
                    .border_color(to_gpui_rgb(palette.accent))
                    .bg(to_gpui_rgb(palette.surface_selected))
                    .text_color(to_gpui_rgb(palette.text_primary));
            } else {
                button = button
                    .border_color(to_gpui_rgb(palette.border))
                    .bg(to_gpui_rgb(palette.panel))
                    .text_color(to_gpui_rgb(palette.text_secondary));
            }
            button
        }))
        .child(status_badge(stream_label, stream_color))
        .child(
            action_button("logs-toggle-pause", pause_label)
                .debug_selector(|| "logs-toggle-pause".to_owned())
                .on_click(cx.listener(move |view, _event: &ClickEvent, _window, cx| {
                    on_event(view, AccessUiEvent::ToggleLogsPaused, cx);
                })),
        )
        .child(
            action_button("logs-clear", "Clear")
                .debug_selector(|| "logs-clear".to_owned())
                .on_click(cx.listener(move |view, _event: &ClickEvent, _window, cx| {
                    on_event(view, AccessUiEvent::ClearLogs, cx);
                })),
        );

    let mut list = div().flex().flex_col().gap(px(8.0));
    if rows.is_empty() {
        list = list.child(
            div()
                .p(px(16.0))
                .rounded(px(6.0))
                .border_1()
                .border_color(to_gpui_rgb(palette.border))
                .bg(to_gpui_rgb(palette.panel))
                .text_sm()
                .text_color(to_gpui_rgb(palette.text_secondary))
                .child("No logs"),
        );
    } else {
        list = list.children(rows.into_iter().map(render_log_row));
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
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(px(12.0))
                .child(
                    div()
                        .text_xl()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(to_gpui_rgb(palette.text_primary))
                        .child("Logs"),
                )
                .child(controls),
        )
        .child(list)
}

fn render_log_row(row: &LogRow) -> Div {
    let palette = DARK_PALETTE;
    let level_text = row.level.trim().to_ascii_uppercase();
    let badge_text = if level_text.is_empty() {
        "INFO".to_owned()
    } else {
        level_text
    };
    let meta = format!(
        "{} | {} | {}",
        format_unix_timestamp(row.recorded_unix),
        row.asset_name,
        row.source
    );

    div()
        .flex()
        .flex_col()
        .p(px(12.0))
        .gap(px(4.0))
        .rounded(px(6.0))
        .border_1()
        .border_color(to_gpui_rgb(palette.border))
        .bg(to_gpui_rgb(palette.panel))
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.0))
                .child(status_badge(badge_text, log_level_color(&row.level)))
                .child(
                    div()
                        .text_xs()
                        .text_color(to_gpui_rgb(palette.text_secondary))
                        .child(meta),
                ),
        )
        .child(
            div()
                .text_sm()
                .text_color(to_gpui_rgb(palette.text_primary))
                .child(SharedString::from(row.message.as_str())),
        )
}

fn log_level_color(level: &str) -> Rgb {
    match level.trim().to_ascii_lowercase().as_str() {
        "error" | "err" | "fatal" | "critical" | "crit" => DARK_PALETTE.status_error,
        "warn" | "warning" => DARK_PALETTE.status_warn,
        _ => DARK_PALETTE.text_secondary,
    }
}
