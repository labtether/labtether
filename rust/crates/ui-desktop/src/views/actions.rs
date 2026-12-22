//! Saved actions.

use gpui::{Context, IntoElement, ParentElement, SharedString};
use labtether_ui_kit::{ButtonKind, Tone, empty_state, tall_row, two_lines};
use labtether_ui_state::{ActionItem, HubAction, RunStatus, Target};

use super::parts::{DOT, hub_button, list_sheet, row_end, state_word};
use super::{PageView, Ui};
use crate::DesktopShell;

pub(super) fn render(ui: &Ui, cx: &Context<DesktopShell>) -> PageView {
    let rows = ui
        .state
        .automation
        .actions
        .iter()
        .map(|action| row(ui, action, cx).into_any_element())
        .collect();
    PageView::new(list_sheet(
        ui,
        rows,
        || empty_state("No saved actions yet", ""),
        cx,
    ))
}

fn row(ui: &Ui, action: &ActionItem, cx: &Context<DesktopShell>) -> impl IntoElement {
    let steps = match action.step_count {
        0 => None,
        1 => Some("1 step".to_owned()),
        count => Some(format!("{count} steps")),
    };
    let targets = (!action.targets.is_empty()).then(|| action.targets.join(", "));
    let detail: Vec<String> = steps.into_iter().chain(targets).collect();
    let id = &action.id;
    tall_row(format!("action-row-{id}"))
        .child(two_lines(
            SharedString::from(action.name.clone()),
            detail.join(DOT),
        ))
        .child(last_run(
            ui,
            action.last_run_status,
            action.last_run_unix,
            Some("Not run yet"),
        ))
        .children(hub_button(
            ui,
            format!("run-action-{id}"),
            HubAction::RunAction(Target::new(&**id, &*action.name)),
            ButtonKind::Secondary,
            cx,
        ))
}

/// "Ran 08:10", "Failed Mon 08:10" or "Running". `never` is said when there was no run.
pub(super) fn last_run(
    ui: &Ui,
    status: Option<RunStatus>,
    unix: Option<i64>,
    never: Option<&'static str>,
) -> gpui::Div {
    let time = unix.map(|unix| ui.clock.short(unix));
    match (status, time) {
        (Some(status @ (RunStatus::Queued | RunStatus::Running)), _) => row_end(status.label()),
        (Some(RunStatus::Failed), time) => state_word(
            Tone::Bad,
            format!("Failed {}", time.unwrap_or_default())
                .trim_end()
                .to_owned(),
        ),
        (_, Some(time)) => row_end(format!("Ran {time}")),
        (Some(RunStatus::Succeeded), None) => row_end("Ran"),
        (None, None) => row_end(never.unwrap_or_default()),
    }
}
