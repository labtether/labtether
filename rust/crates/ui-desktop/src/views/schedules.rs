//! Schedules view: cron and interval rows with next run time, Enable/Disable, and Run Now.

use gpui::{
    ClickEvent, Context, Div, FontWeight, InteractiveElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, div, px,
};
use labtether_ui_kit::{DARK_PALETTE, Rgb, action_button, status_badge, to_gpui_rgb};
use labtether_ui_state::{ActionRunStatus, AutomationUiEvent, AutomationUiState, ScheduleItem};

pub(crate) fn render<V: 'static>(
    state: &AutomationUiState,
    cx: &Context<V>,
    on_event: fn(&mut V, AutomationUiEvent, &mut Context<V>),
) -> Div {
    let palette = DARK_PALETTE;
    let mut list = div().flex().flex_col().gap(px(8.0));

    if state.schedules.is_empty() {
        list = list.child(
            div()
                .p(px(16.0))
                .rounded(px(6.0))
                .border_1()
                .border_color(to_gpui_rgb(palette.border))
                .bg(to_gpui_rgb(palette.panel))
                .text_sm()
                .text_color(to_gpui_rgb(palette.text_secondary))
                .child("No schedules"),
        );
    } else {
        list = list.children(
            state
                .schedules
                .iter()
                .enumerate()
                .map(|(idx, schedule)| render_schedule_row(idx, schedule, cx, on_event)),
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
                .child("Schedules"),
        )
        .child(list)
}

fn render_schedule_row<V: 'static>(
    idx: usize,
    schedule: &ScheduleItem,
    cx: &Context<V>,
    on_event: fn(&mut V, AutomationUiEvent, &mut Context<V>),
) -> Div {
    let palette = DARK_PALETTE;
    let (enabled_label, enabled_color, toggle_label) = if schedule.enabled {
        ("Enabled", palette.status_online, "Disable")
    } else {
        ("Disabled", palette.text_secondary, "Enable")
    };
    let pattern_meta = format!(
        "{}: {} | Target: {}",
        schedule.kind.kind_label(),
        schedule.kind.expression(),
        schedule.target_scope
    );
    let next_run_meta = if !schedule.enabled {
        "Next run: Paused".to_owned()
    } else if let Some(next) = schedule.next_run_at.as_deref()
        && !next.trim().is_empty()
    {
        format!("Next run: {next}")
    } else {
        "Next run: Not scheduled".to_owned()
    };

    let mut header = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.0))
        .child(
            div()
                .text_sm()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(to_gpui_rgb(palette.text_primary))
                .child(SharedString::from(schedule.name.as_str())),
        )
        .child(status_badge(enabled_label, enabled_color));
    if schedule.last_run_status != ActionRunStatus::Never {
        header = header.child(status_badge(
            schedule.last_run_status.label(),
            run_status_color(schedule.last_run_status),
        ));
    }

    let toggle_click_id = schedule.id.clone();
    let toggle_selector_id = schedule.id.clone();
    let toggle_button_id = SharedString::from(format!("toggle-schedule-{idx}-{}", schedule.id));

    let run_click_id = schedule.id.clone();
    let run_selector_id = schedule.id.clone();
    let run_button_id = SharedString::from(format!("run-schedule-{idx}-{}", schedule.id));

    div()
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
                .child(header)
                .child(
                    div()
                        .text_xs()
                        .text_color(to_gpui_rgb(palette.text_secondary))
                        .child(pattern_meta),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(to_gpui_rgb(palette.text_secondary))
                        .child(next_run_meta),
                ),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.0))
                .child(
                    action_button(toggle_button_id, toggle_label)
                        .debug_selector(move || format!("toggle-schedule-{toggle_selector_id}"))
                        .on_click(cx.listener(move |view, _event: &ClickEvent, _window, cx| {
                            on_event(
                                view,
                                AutomationUiEvent::ToggleSchedule {
                                    id: toggle_click_id.clone(),
                                },
                                cx,
                            );
                        })),
                )
                .child(
                    action_button(run_button_id, "Run Now")
                        .debug_selector(move || format!("run-schedule-{run_selector_id}"))
                        .on_click(cx.listener(move |view, _event: &ClickEvent, _window, cx| {
                            on_event(
                                view,
                                AutomationUiEvent::RunScheduleNow {
                                    id: run_click_id.clone(),
                                },
                                cx,
                            );
                        })),
                ),
        )
}

fn run_status_color(status: ActionRunStatus) -> Rgb {
    match status {
        ActionRunStatus::Succeeded => DARK_PALETTE.status_online,
        ActionRunStatus::Queued => DARK_PALETTE.status_warn,
        ActionRunStatus::Running => DARK_PALETTE.accent,
        ActionRunStatus::Failed => DARK_PALETTE.status_error,
        ActionRunStatus::Never => DARK_PALETTE.text_secondary,
    }
}
