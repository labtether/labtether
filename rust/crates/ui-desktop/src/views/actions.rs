//! Saved actions, and how the last run went.

use gpui::{
    Context, Div, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, div, prelude::FluentBuilder,
};
use labtether_client_core::record_edits::RecordKind as Kind;
use labtether_ui_kit::{
    ButtonKind, clickable, detail_panel, empty_state, key_value, tall_row, two_lines,
};
use labtether_ui_state::forms::records::{ActionForm, RecordKind};
use labtether_ui_state::{ActionItem, HubAction, Target};

use super::parts::{ActionMenu, DOT, close_panel, hub_button, list_sheet, on_click};
use super::record_buttons::{edit_item, with_new_button};
use super::runs::{last_run, last_run_time, report};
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
        || empty_state("No saved actions yet", ""),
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
    clickable(tall_row(format!("action-row-{id}")), selected)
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
            HubAction::RunAction(target),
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
    let running = ui.state.is_pending(&run);
    detail_panel(action.name.clone(), close_panel(cx))
        .debug_selector(|| "action-detail".to_owned())
        .child(
            div()
                .flex()
                .flex_col()
                .when(!action.targets.is_empty(), |rows| {
                    rows.child(key_value("Runs on", action.targets.join(", ")))
                })
                .children(
                    last_run_time(ui, &action.id, action.last_run_unix)
                        .map(|time| key_value("Last run", time)),
                ),
        )
        .child(report(
            ui,
            &action.id,
            running,
            action.last_error.as_deref(),
        ))
}
