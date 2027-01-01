//! Health checks.

use gpui::{Context, IntoElement, ParentElement, SharedString, Styled, px};
use labtether_client_core::record_edits::RecordKind as Kind;
use labtether_ui_kit::{Icon, Tone, empty_state, tall_row, two_lines};
use labtether_ui_state::forms::records::{HealthCheckForm, RecordKind};
use labtether_ui_state::{HealthCheckItem, HealthStatus, HubAction, Target};

use super::logo_row::{logo_tile, place_and_state};
use super::parts::{ActionMenu, health_tone, list_sheet, moment, row_end};
use super::record_buttons::{edit_item, with_new_button};
use super::{PageView, Ui};
use crate::DesktopShell;

const CHECKED_WIDTH: f32 = 148.0;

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
    let tone = if check.enabled {
        health_tone(check.status)
    } else {
        Tone::Neutral
    };
    let problem = matches!(tone, Tone::Warn | Tone::Bad).then(|| {
        let word = check.status.label();
        let reason = check.last_error.as_deref().unwrap_or_default();
        match reason.trim_end_matches('.') {
            "" => word.to_owned(),
            reason => format!("{word}: {reason}"),
        }
    });
    let latency = check
        .latency_ms
        .filter(|_| check.enabled && check.status == HealthStatus::Up);
    let checked = match check.last_checked_unix {
        _ if !check.enabled => "Off".to_owned(),
        Some(unix) => format!("Checked {}", moment(ui, unix)),
        None => check.status.label().to_owned(),
    };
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
    tall_row(format!("health-check-row-{}", check.id))
        .child(logo_tile([&*check.name], Icon::Health, 32.0, tone))
        .child(two_lines(
            SharedString::from(check.name.clone()),
            place_and_state(check.target.clone(), tone, problem),
        ))
        .children(latency.map(|ms| row_end(format!("{ms} ms"))))
        .child(row_end(checked).w(px(CHECKED_WIDTH)).text_right())
        .children(menu.build())
}
