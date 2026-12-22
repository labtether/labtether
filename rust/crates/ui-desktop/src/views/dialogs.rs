//! The dialogs: confirm an action, set up the Hub, and the forms.

use gpui::{
    Context, Div, FocusHandle, InteractiveElement, ParentElement, StatefulInteractiveElement,
    Styled, div, prelude::FluentBuilder, px,
};
use labtether_ui_kit::{
    TextStyles, danger_button, dialog, dialog_footer, primary_button, quiet_button, scrim, solid,
    theme,
};
use labtether_ui_state::{Dialog, HubAction};

use super::parts::on_click;
use super::{Ui, connect_form, docker, files, forms, incident_dialog};
use crate::DesktopShell;

pub(super) const WIDTH: f32 = 440.0;

pub(super) fn render(
    ui: &Ui,
    focus: &FocusHandle,
    cancel_focus: &FocusHandle,
    cx: &Context<DesktopShell>,
) -> Option<Div> {
    let panel = match ui.state.dialog.as_ref()? {
        Dialog::Confirm(action) => confirm(action, cancel_focus, cx)?,
        Dialog::Connection => dialog("Hub connection")
            .debug_selector(|| "connection-dialog".to_owned())
            .child(connect_form::render(ui, true, cx)),
        Dialog::Form(open) => forms::render(ui, open, cx),
        Dialog::File(open) => files::dialog(ui, open, cancel_focus, cx),
        Dialog::Docker(open) => docker::dialog(ui, open, cx),
        Dialog::Incident(open) => incident_dialog::render(ui, open, cx),
    };
    let width = match &ui.state.dialog {
        Some(Dialog::Form(open)) => forms::width(&open.form),
        Some(Dialog::File(open)) => files::width(open),
        Some(Dialog::Docker(open)) => docker::dialog_width(&open.form),
        Some(Dialog::Incident(_)) => incident_dialog::WIDTH,
        _ => WIDTH,
    };
    // Tab stays inside this block.
    Some(
        scrim().child(
            div()
                .track_focus(focus)
                .tab_group()
                .flex()
                .flex_col()
                .w(px(width))
                .max_w_full()
                .max_h_full()
                .child(panel),
        ),
    )
}

fn confirm(
    action: &HubAction,
    cancel_focus: &FocusHandle,
    cx: &Context<DesktopShell>,
) -> Option<Div> {
    let question = action.confirmation()?;
    let sent = action.clone();
    let button = if action.is_danger() {
        danger_button
    } else {
        primary_button
    };
    Some(
        dialog(question.title)
            .debug_selector(|| "confirm-dialog".to_owned())
            .when_some(question.body, |panel, body| {
                panel.child(
                    div()
                        .text_body()
                        .text_color(solid(theme().text2))
                        .child(body),
                )
            })
            .child(
                dialog_footer()
                    .child(
                        quiet_button("dialog-cancel", "Cancel")
                            .track_focus(cancel_focus)
                            .on_click(on_click(cx, |shell, window, cx| {
                                shell.close_dialog(window, cx);
                            })),
                    )
                    .child(button("dialog-confirm", action.label()).on_click(on_click(
                        cx,
                        move |shell, window, cx| {
                            shell.close_dialog(window, cx);
                            shell.perform(sent.clone(), cx);
                        },
                    ))),
            ),
    )
}
