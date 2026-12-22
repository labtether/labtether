//! Schedules: what runs, when, and how it went last time.

use gpui::{Context, IntoElement, ParentElement, SharedString};
use labtether_ui_kit::{empty_state, tall_row, two_lines};
use labtether_ui_state::{HubAction, ScheduleItem, Target};

use super::actions::last_run;
use super::parts::{DOT, hub_menu, list_sheet, row_end};
use super::words::cron_words;
use super::{PageView, Ui};
use crate::DesktopShell;

pub(super) fn render(ui: &Ui, cx: &Context<DesktopShell>) -> PageView {
    let rows = ui
        .state
        .automation
        .schedules
        .iter()
        .map(|schedule| row(ui, schedule, cx).into_any_element())
        .collect();
    PageView::new(list_sheet(
        ui,
        rows,
        || empty_state("No schedules yet", ""),
        cx,
    ))
}

fn row(ui: &Ui, schedule: &ScheduleItem, cx: &Context<DesktopShell>) -> impl IntoElement {
    let mut detail = vec![cron_words(&schedule.cron)];
    detail.extend(schedule.job.as_ref().map(|job| format!("Runs {job}")));
    if !schedule.targets.is_empty() {
        detail.push(schedule.targets.join(", "));
    }
    let next = match (schedule.enabled, schedule.next_run_unix) {
        (false, _) => Some("Off".to_owned()),
        (true, Some(unix)) => Some(format!("Next {}", ui.clock.short(unix))),
        (true, None) => None,
    };
    let id = &schedule.id;
    let target = Target::new(&**id, &*schedule.name);
    tall_row(format!("schedule-row-{id}"))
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
        .children(next.map(row_end))
        .children(hub_menu(
            format!("schedule-menu-{id}"),
            &schedule.name,
            [
                HubAction::RunSchedule(target.clone()),
                HubAction::SetScheduleEnabled(target, !schedule.enabled),
            ],
            cx,
        ))
}
