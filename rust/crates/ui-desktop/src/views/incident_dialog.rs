//! The dialogs about an incident: a new one, its facts, and its review.

use std::ops::Range;

use gpui::{
    AnyElement, Context, Div, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, Window, div, px, uniform_list,
};
use labtether_ui_kit::{
    dialog, dialog_footer, field_label, note, primary_button, quiet_button, segment, segments,
    solid, theme,
};
use labtether_ui_state::Dialog;
use labtether_ui_state::incidents::{IncidentDialog, IncidentForm, SEVERITIES, severity_label};

use super::Ui;
use super::forms::{column, problem, tick_row};
use super::incident_words::device_names;
use super::parts::on_click;
use super::record_forms::scrolling;
use crate::DesktopShell;
use crate::incidents::IncidentInputs;
use crate::keybindings::FORM_CONTEXT;

pub(super) const WIDTH: f32 = 520.0;
const ROW: f32 = 36.0;
const DEVICES_HEIGHT: f32 = 180.0;

pub(super) fn render(ui: &Ui, open: &IncidentDialog, cx: &Context<DesktopShell>) -> Div {
    let inputs = ui.inputs.incident.as_ref();
    let is_review = matches!(open.form, IncidentForm::Review(_));
    // An error while the title is empty is about the title, and stands below it.
    let has_title = inputs.is_none_or(|it| !it.title.read(cx).text().trim().is_empty());
    let (title_error, error) = match open.error.clone() {
        error if is_review || has_title => (None, error),
        error => (error, None),
    };
    let content = inputs.map(|inputs| match &open.form {
        IncidentForm::New | IncidentForm::Facts(_) => facts(ui, open, inputs, title_error, cx),
        IncidentForm::Review(_) => review(inputs),
    });
    let submit = primary_button("incident-submit", open.submit_label());
    let submit = if open.sent.is_some() {
        primary_button("incident-submit", "Sending").opacity(0.6)
    } else {
        submit.on_click(on_click(cx, |shell, _, cx| {
            shell.submit_incident(cx);
        }))
    };
    dialog(open.title())
        .debug_selector(|| "incident-dialog".to_owned())
        .key_context(FORM_CONTEXT)
        .w(px(WIDTH))
        .min_h(px(0.0))
        .children(content.map(scrolling))
        .children(error.map(problem))
        .child(
            dialog_footer()
                .child(
                    quiet_button("dialog-cancel", "Cancel")
                        .on_click(on_click(cx, |shell, window, cx| {
                            shell.close_dialog(window, cx)
                        })),
                )
                .child(submit),
        )
}

fn facts(
    ui: &Ui,
    open: &IncidentDialog,
    inputs: &IncidentInputs,
    title_error: Option<String>,
    cx: &Context<DesktopShell>,
) -> Div {
    let severities = SEVERITIES.map(|severity| {
        let id = format!("incident-severity-{severity}");
        segment(id, severity_label(severity), open.severity == severity).on_click(on_click(
            cx,
            move |shell, _, cx| {
                shell.change_incident_dialog(|it| severity.clone_into(&mut it.severity), cx);
            },
        ))
    });
    column()
        .child(field_label("Title", inputs.title.clone()).children(title_error.map(problem)))
        .child(field_label("Description", inputs.summary.clone()))
        .child(field_label(
            "Severity",
            div().flex().child(segments().children(severities)),
        ))
        .child(devices(ui, open, cx))
}

/// Every device with a tick for the chosen ones. Only the rows in view are built.
fn devices(ui: &Ui, open: &IncidentDialog, cx: &Context<DesktopShell>) -> Div {
    let count = ui.state.nodes.len();
    // The list is longer than its window, so the label says what is ticked.
    let label = match device_names(ui.state, &open.devices) {
        _ if open.devices.is_empty() => "Devices".to_owned(),
        Some(names) => format!("Devices: {names}"),
        None => format!("Devices: {} chosen", open.devices.len()),
    };
    if count == 0 {
        return field_label(label, note("No devices yet").px(px(0.0)));
    }
    let build = |shell: &mut DesktopShell,
                 range: Range<usize>,
                 _: &mut Window,
                 cx: &mut Context<DesktopShell>| {
        range
            .filter_map(|index| device(shell, index, cx))
            .collect::<Vec<_>>()
    };
    let rows = uniform_list("incident-devices", count, cx.processor(build))
        .h(px(DEVICES_HEIGHT.min(ROW * count as f32)))
        .w_full();
    field_label(
        label,
        div()
            .p(px(4.0))
            .rounded(px(8.0))
            .border_1()
            .border_color(solid(theme().field_line))
            .child(rows),
    )
}

fn device(shell: &DesktopShell, index: usize, cx: &Context<DesktopShell>) -> Option<AnyElement> {
    let state = shell.state();
    let id = state.nodes.get(index)?.asset_id.clone();
    let Some(Dialog::Incident(open)) = &state.dialog else {
        return None;
    };
    let name = state.device_name(&id).to_owned();
    let chosen = open.devices.contains(&id);
    let row = tick_row(format!("incident-pick-{id}"), name, chosen);
    let row = row.on_click(on_click(cx, move |shell, _, cx| {
        shell.change_incident_dialog(|open| open.toggle(&id), cx);
    }));
    Some(row.into_any_element())
}

fn review(inputs: &IncidentInputs) -> Div {
    let follow_ups = div()
        .flex()
        .flex_col()
        .gap(px(6.0))
        .children(inputs.follow_ups.iter().cloned());
    column()
        .child(field_label("Root cause", inputs.root_cause.clone()))
        .child(field_label("Follow-ups", follow_ups))
        .child(field_label(
            "Lessons learned",
            inputs.lessons_learned.clone(),
        ))
}
