//! Health checks.

use gpui::{Context, IntoElement, ParentElement, SharedString};
use labtether_ui_kit::{empty_state, list_row};
use labtether_ui_state::{HealthCheckItem, HealthStatus};

use super::parts::{DOT, health_tone, list_sheet, moment, one_line, row_dot, row_end, state_word};
use super::{PageView, Ui};
use crate::DesktopShell;

pub(super) fn render(ui: &Ui, cx: &Context<DesktopShell>) -> PageView {
    let rows = ui
        .state
        .automation
        .health_checks
        .iter()
        .map(|check| row(ui, check).into_any_element())
        .collect();
    PageView::new(list_sheet(
        ui,
        rows,
        || empty_state("No health checks yet", ""),
        cx,
    ))
}

fn row(ui: &Ui, check: &HealthCheckItem) -> impl IntoElement {
    let tone = health_tone(check.status);
    let mut detail = vec![check.target.clone()];
    if check.status.is_problem() {
        detail.extend(check.last_error.clone());
    } else if check.status == HealthStatus::Up {
        detail.extend(check.latency_ms.map(|ms| format!("{ms} ms")));
    }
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
        .child(state_word(tone, check.status.label()))
}
