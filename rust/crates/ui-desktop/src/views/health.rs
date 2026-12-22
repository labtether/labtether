//! Health checks.

use gpui::{Context, IntoElement, ParentElement, SharedString};
use labtether_client_core::record_edits::RecordKind as Kind;
use labtether_ui_kit::{Tone, empty_state, list_row};
use labtether_ui_state::forms::records::{HealthCheckForm, RecordKind};
use labtether_ui_state::{HealthCheckItem, HealthStatus, HubAction, Target};

use super::parts::{
    ActionMenu, DOT, health_tone, list_sheet, moment, one_line, row_dot, row_end, state_word,
};
use super::record_buttons::{edit_item, with_new_button};
use super::{PageView, Ui};
use crate::DesktopShell;

pub(super) fn render(ui: &Ui, cx: &Context<DesktopShell>) -> PageView {
    let rows = ui
        .state
        .automation
        .health_checks
        .iter()
        .map(|check| row(ui, check, cx).into_any_element())
        .collect();
    let page = PageView::new(list_sheet(
        ui,
        rows,
        || empty_state("No health checks yet", ""),
        cx,
    ));
    let new = || RecordKind::HealthCheck(HealthCheckForm::default());
    with_new_button(page, ui, Kind::HealthCheck, "New health check", new, cx)
}

fn row(ui: &Ui, check: &HealthCheckItem, cx: &Context<DesktopShell>) -> impl IntoElement {
    // The last result of a check that is off says nothing about now.
    let (tone, state) = if check.enabled {
        (health_tone(check.status), check.status.label())
    } else {
        (Tone::Neutral, "Off")
    };
    let mut detail = vec![check.target.clone()];
    if !check.enabled {
        // Only the target.
    } else if check.status.is_problem() {
        detail.extend(check.last_error.clone());
    } else if check.status == HealthStatus::Up {
        detail.extend(check.latency_ms.map(|ms| format!("{ms} ms")));
    }
    let target = Target::new(&*check.id, &*check.name);
    let menu = ActionMenu::new(
        ui,
        format!("health-check-menu-{}", check.id),
        &check.name,
        cx,
    );
    let menu = edit_item(menu, ui, Kind::HealthCheck, &check.id)
        .hub(HubAction::SetHealthCheckEnabled(
            target.clone(),
            !check.enabled,
        ))
        .hub(HubAction::DeleteHealthCheck(target));
    list_row(format!("health-check-row-{}", check.id))
        .child(row_dot(tone))
        .child(one_line(
            SharedString::from(check.name.clone()),
            detail.join(DOT),
        ))
        .children(
            check
                .last_checked_unix
                .map(|unix| row_end(format!("Checked {}", moment(ui, unix)))),
        )
        .child(state_word(tone, state))
        .children(menu.build())
}
