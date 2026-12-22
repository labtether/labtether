//! Schedules: what runs, when, and how it went last time.

use gpui::{
    Context, Div, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, div, prelude::FluentBuilder,
};
use labtether_client_core::record_edits::RecordKind as Kind;
use labtether_ui_kit::{clickable, detail_panel, empty_state, key_value, tall_row, two_lines};
use labtether_ui_state::forms::records::{RecordKind, ScheduleForm};
use labtether_ui_state::{HubAction, ScheduleItem, Target};

use super::parts::{ActionMenu, DOT, close_panel, list_sheet, on_click, row_end};
use super::record_buttons::{edit_item, with_new_button};
use super::runs::{last_run, last_run_time, report};
use super::words::cron_words;
use super::{PageView, Ui};
use crate::DesktopShell;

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
    let menu = ActionMenu::new(ui, format!("schedule-menu-{id}"), &schedule.name, cx)
        .hub(HubAction::RunSchedule(target.clone()));
    let menu = edit_item(menu, ui, Kind::Schedule, &id)
        .hub(HubAction::SetScheduleEnabled(
            target.clone(),
            !schedule.enabled,
        ))
        .hub(HubAction::DeleteSchedule(target));
    clickable(tall_row(format!("schedule-row-{id}")), selected)
        .child(two_lines(
            SharedString::from(schedule.name.clone()),
            detail.join(DOT),
        ))
        .child(last_run(
            ui,
            schedule.last_run_status,
            schedule.last_run_unix,
            None,
        ))
        .children(next_run(ui, schedule).map(row_end))
        .children(menu.build())
        .on_click(on_click(cx, move |shell, _, cx| {
            shell.state.automation.selected_schedule_id = Some(id.clone());
            cx.notify();
        }))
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
    let running = ui.state.is_pending(&run);
    detail_panel(schedule.name.clone(), close_panel(cx))
        .debug_selector(|| "schedule-detail".to_owned())
        .child(
            div()
                .flex()
                .flex_col()
                .child(key_value("When", cron_words(&schedule.cron)))
                .children(schedule.job.clone().map(|job| key_value("Runs", job)))
                .when(!schedule.targets.is_empty(), |rows| {
                    rows.child(key_value("Runs on", schedule.targets.join(", ")))
                })
                .children(
                    last_run_time(ui, &schedule.id, schedule.last_run_unix)
                        .map(|time| key_value("Last run", time)),
                )
                .children(
                    schedule
                        .next_run_unix
                        .map(|unix| key_value("Next run", ui.clock.short(unix))),
                ),
        )
        .child(report(
            ui,
            &schedule.id,
            running,
            schedule.last_error.as_deref(),
        ))
}
