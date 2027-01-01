//! Schedules: what runs, when, and how it went last time.

use gpui::{
    Context, Div, InteractiveElement, IntoElement, ParentElement, StatefulInteractiveElement,
    Styled, div, prelude::FluentBuilder, px,
};
use labtether_client_core::record_edits::RecordKind as Kind;
use labtether_ui_kit::{TextStyles, clickable, detail_panel, empty_state, key_value, tall_row};
use labtether_ui_state::forms::records::{RecordKind, ScheduleForm};
use labtether_ui_state::{HubAction, RunStatus, ScheduleItem, Target};

use super::parts::{ActionMenu, DOT, close_panel, list_sheet, on_click, row_end};
use super::record_buttons::{edit_item, with_new_button};
use super::runs::{
    WITH_TIMES, failure, last_run, last_run_line, list_width, named, report, status_now,
};
use super::words::cron_words;
use super::{PageView, Ui};
use crate::DesktopShell;

const TIME_WIDTH: f32 = 112.0;
/// A narrower list shows only when a schedule runs next.
const WITH_LAST_RUN: f32 = 700.0;

pub(super) fn render(ui: &Ui, cx: &Context<DesktopShell>) -> PageView {
    let automation = &ui.state.automation;
    let rows = automation
        .schedules
        .iter()
        .map(|schedule| row(ui, schedule, cx).into_any_element())
        .collect();
    let chosen = automation.selected_schedule_id.as_deref();
    let schedule = automation
        .schedules
        .iter()
        .find(|schedule| Some(&*schedule.id) == chosen);
    let page = PageView::new(list_sheet(
        ui,
        rows,
        || empty_state("No schedules yet", ""),
        cx,
    ))
    .panel(
        chosen.unwrap_or_default().to_owned(),
        schedule.map(|schedule| details(ui, schedule, cx)),
    );
    let new = || RecordKind::Schedule(ScheduleForm::default());
    with_new_button(page, ui, Kind::Schedule, "New schedule", new, cx)
}

fn row(ui: &Ui, schedule: &ScheduleItem, cx: &Context<DesktopShell>) -> impl IntoElement {
    let mut detail = vec![cron_words(&schedule.cron)];
    detail.extend(schedule.job.as_ref().map(|job| format!("Runs {job}")));
    if !schedule.targets.is_empty() {
        detail.push(schedule.targets.join(", "));
    }
    let id = schedule.id.clone();
    let selected = ui.state.automation.selected_schedule_id.as_deref() == Some(&*id);
    let target = Target::new(&*id, &*schedule.name);
    let run = HubAction::RunSchedule(target.clone());
    let menu =
        ActionMenu::new(ui, format!("schedule-menu-{id}"), &schedule.name, cx).hub(run.clone());
    let menu = edit_item(menu, ui, Kind::Schedule, &id)
        .hub(HubAction::SetScheduleEnabled(
            target.clone(),
            !schedule.enabled,
        ))
        .hub(HubAction::DeleteSchedule(target));
    let status = status_now(ui, &run, schedule.last_run_status);
    // Nobody waits for a schedule that is off.
    let failed = schedule.enabled && status == Some(RunStatus::Failed);
    let why = || {
        failure(
            ui,
            schedule.last_run_unix,
            &[schedule.last_error.as_deref()],
        )
    };
    let has_panel = ui.state.automation.selected_schedule_id.is_some();
    let width = list_width(ui, has_panel);
    let is_running = status == Some(RunStatus::Running);
    clickable(tall_row(format!("schedule-row-{id}")), selected)
        .aria_label(schedule.name.clone())
        .child(named(&schedule.name, detail.join(DOT), failed.then(why)))
        .when(width >= WITH_LAST_RUN || is_running, |row| {
            row.child(time_cell().child(last_run(ui, status, schedule.last_run_unix, "")))
        })
        .when(width >= WITH_TIMES, |row| {
            row.child(time_cell().children(next_run(ui, schedule).map(row_end)))
        })
        .when(width < WITH_TIMES && !schedule.enabled, |row| {
            row.child(row_end("Off"))
        })
        .children(menu.build())
        .on_click(on_click(cx, move |shell, _, cx| {
            shell.state.automation.selected_schedule_id = Some(id.clone());
            cx.notify();
        }))
}

/// The times stand below each other.
fn time_cell() -> Div {
    div().flex().flex_none().justify_end().w(px(TIME_WIDTH))
}

/// "Next Wed 03:00", or "Off".
fn next_run(ui: &Ui, schedule: &ScheduleItem) -> Option<String> {
    match (schedule.enabled, schedule.next_run_unix) {
        (false, _) => Some("Off".to_owned()),
        (true, Some(unix)) => Some(format!("Next {}", ui.clock.short(unix))),
        (true, None) => None,
    }
}

fn details(ui: &Ui, schedule: &ScheduleItem, cx: &Context<DesktopShell>) -> Div {
    let run = HubAction::RunSchedule(Target::new(&*schedule.id, &*schedule.name));
    let status = status_now(ui, &run, schedule.last_run_status);
    let is_running = status == Some(RunStatus::Running);
    detail_panel(schedule.name.clone(), close_panel(cx))
        .debug_selector(|| "schedule-detail".to_owned())
        .child(
            div()
                .flex()
                .flex_col()
                .child(key_value("When", cron_words(&schedule.cron)))
                .children(schedule.job.clone().map(|job| {
                    let words = div().child(job);
                    key_value(
                        "Runs",
                        if schedule.action_id.is_some() {
                            words
                        } else {
                            words.text_mono().line_height(px(20.0))
                        },
                    )
                }))
                .when(!schedule.targets.is_empty(), |rows| {
                    rows.child(key_value("Runs on", schedule.targets.join(", ")))
                })
                .children(last_run_line(
                    ui,
                    &schedule.id,
                    status,
                    schedule.last_run_unix,
                ))
                .children(match (schedule.enabled, schedule.next_run_unix) {
                    (false, _) => Some(key_value("Next run", "Off")),
                    (true, next) => next.map(|unix| key_value("Next run", ui.clock.short(unix))),
                }),
        )
        .when(!is_running, |panel| {
            panel.children(report(ui, &schedule.id, schedule.last_error.as_deref()))
        })
}
