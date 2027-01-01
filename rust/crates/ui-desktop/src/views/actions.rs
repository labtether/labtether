//! Saved actions, and how the last run went.

use gpui::{
    Context, Div, InteractiveElement, IntoElement, ParentElement, StatefulInteractiveElement,
    Styled, div, prelude::FluentBuilder,
};
use labtether_client_core::record_edits::RecordKind as Kind;
use labtether_ui_kit::{
    ButtonKind, TextStyles, clickable, detail_panel, empty_state, key_value, solid, tall_row, theme,
};
use labtether_ui_state::forms::records::{ActionForm, RecordKind};
use labtether_ui_state::{ActionItem, HubAction, RunStatus, Target};

use super::parts::{ActionMenu, DOT, close_panel, hub_button, list_sheet, on_click};
use super::record_buttons::{edit_item, with_new_button};
use super::runs::{
    WITH_TIMES, failure, last_run, last_run_line, list_width, named, report, status_now, steps,
};
use super::{PageView, Ui};
use crate::DesktopShell;

pub(super) fn render(ui: &Ui, cx: &Context<DesktopShell>) -> PageView {
    let automation = &ui.state.automation;
    let rows = automation
        .actions
        .iter()
        .map(|action| row(ui, action, cx).into_any_element())
        .collect();
    let chosen = automation.selected_action_id.as_deref();
    let action = automation
        .actions
        .iter()
        .find(|action| Some(&*action.id) == chosen);
    let page = PageView::new(list_sheet(
        ui,
        rows,
        || empty_state("No actions yet", ""),
        cx,
    ))
    .panel(
        chosen.unwrap_or_default().to_owned(),
        action.map(|action| details(ui, action, cx)),
    );
    let new = || RecordKind::Action(ActionForm::default());
    with_new_button(page, ui, Kind::Action, "New action", new, cx)
}

fn row(ui: &Ui, action: &ActionItem, cx: &Context<DesktopShell>) -> impl IntoElement {
    let steps = match action.step_count {
        0 => None,
        1 => Some("1 step".to_owned()),
        count => Some(format!("{count} steps")),
    };
    let targets = (!action.targets.is_empty()).then(|| action.targets.join(", "));
    let detail: Vec<String> = steps.into_iter().chain(targets).collect();
    let id = action.id.clone();
    let selected = ui.state.automation.selected_action_id.as_deref() == Some(&*id);
    let target = Target::new(&*id, &*action.name);
    let menu = ActionMenu::new(ui, format!("action-menu-{id}"), &action.name, cx);
    let menu = edit_item(menu, ui, Kind::Action, &id).hub(HubAction::DeleteAction(target.clone()));
    let run = HubAction::RunAction(target);
    // The button says that it runs.
    let is_running = ui.state.is_pending(&run);
    let failed = !is_running && action.last_run_status == Some(RunStatus::Failed);
    let has_panel = ui.state.automation.selected_action_id.is_some();
    let has_room = list_width(ui, has_panel) >= WITH_TIMES;
    let why = || failure(ui, action.last_run_unix, &[action.last_error.as_deref()]);
    clickable(tall_row(format!("action-row-{id}")), selected)
        .aria_label(action.name.clone())
        .child(named(&action.name, detail.join(DOT), failed.then(why)))
        .children((!is_running && has_room).then(|| {
            let (status, time) = (action.last_run_status, action.last_run_unix);
            last_run(ui, status, time, "Not run yet")
        }))
        .children(hub_button(
            ui,
            format!("run-action-{id}"),
            run,
            ButtonKind::Secondary,
            cx,
        ))
        .children(menu.build())
        .on_click(on_click(cx, move |shell, _, cx| {
            shell.state.automation.selected_action_id = Some(id.clone());
            cx.notify();
        }))
}

fn details(ui: &Ui, action: &ActionItem, cx: &Context<DesktopShell>) -> Div {
    let run = HubAction::RunAction(Target::new(&*action.id, &*action.name));
    let status = status_now(ui, &run, action.last_run_status);
    let is_running = status == Some(RunStatus::Running);
    let has_report = !is_running && ui.state.automation.reports.contains_key(&action.id);
    detail_panel(action.name.clone(), close_panel(cx))
        .debug_selector(|| "action-detail".to_owned())
        .when(!action.description.is_empty(), |panel| {
            panel.child(
                div()
                    .text_body()
                    .text_color(solid(theme().text2))
                    .child(action.description.clone()),
            )
        })
        .child(
            div()
                .flex()
                .flex_col()
                .when(!action.targets.is_empty(), |rows| {
                    rows.child(key_value("Runs on", action.targets.join(", ")))
                })
                .children(last_run_line(ui, &action.id, status, action.last_run_unix)),
        )
        .when(!is_running, |panel| {
            panel.children(report(ui, &action.id, action.last_error.as_deref()))
        })
        .when(!action.steps.is_empty() && !has_report, |panel| {
            panel.child(steps(ui, action))
        })
}
