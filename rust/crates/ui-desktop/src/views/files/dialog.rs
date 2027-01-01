//! The dialogs about a file: a new name, whether to delete, and the start of a text.

use std::ops::Range;

use gpui::{
    Context, Div, FocusHandle, InteractiveElement, ListHorizontalSizingBehavior,
    ListSizingBehavior, ParentElement, SharedString, StatefulInteractiveElement, Styled, Window,
    div, px, uniform_list,
};
use labtether_ui_kit::{
    ButtonKind, TextStyles, button, dialog, dialog_footer, field_label, quiet_button, solid, theme,
};
use labtether_ui_state::files::{
    FileDialog, FileQuestion, Preview, PreviewText, file_name, size_words,
};
use labtether_ui_state::{Dialog, Target};

use super::super::Ui;
use super::super::parts::on_click;
use crate::DesktopShell;
use crate::keybindings::FORM_CONTEXT;

const WIDTH: f32 = 440.0;
const PREVIEW_WIDTH: f32 = 820.0;
const PREVIEW_HEIGHT: f32 = 440.0;

pub(in crate::views) const fn width(open: &FileDialog) -> f32 {
    match open {
        FileDialog::Ask { .. } => WIDTH,
        FileDialog::Preview(_) => PREVIEW_WIDTH,
    }
}

pub(in crate::views) fn render(
    ui: &Ui,
    open: &FileDialog,
    cancel_focus: &FocusHandle,
    cx: &Context<DesktopShell>,
) -> Div {
    match open {
        FileDialog::Ask {
            device,
            question,
            sent,
            error,
        } => {
            let busy = sent.is_some();
            ask(
                ui,
                device,
                question,
                busy,
                error.as_deref(),
                cancel_focus,
                cx,
            )
        }
        FileDialog::Preview(open) => preview(open, cancel_focus, cx),
    }
}

fn close(
    label: &'static str,
    focus: &FocusHandle,
    cx: &Context<DesktopShell>,
) -> gpui::Stateful<Div> {
    quiet_button("dialog-cancel", label)
        .track_focus(focus)
        .on_click(on_click(cx, |shell, window, cx| {
            shell.close_dialog(window, cx);
        }))
}

fn ask(
    ui: &Ui,
    device: &Target,
    question: &FileQuestion,
    busy: bool,
    error: Option<&str>,
    cancel_focus: &FocusHandle,
    cx: &Context<DesktopShell>,
) -> Div {
    let about = match question {
        FileQuestion::Delete {
            path,
            is_folder: true,
        } => format!("Everything in {path} on {device} is lost."),
        FileQuestion::Delete { path, .. } => format!("{path} on {device} is lost."),
        FileQuestion::NewFolder(folder) => format!("In {folder} on {device}."),
        _ => format!("On {device}."),
    };
    let kind = if question.is_danger() {
        ButtonKind::Danger
    } else {
        ButtonKind::Primary
    };
    let send = if busy {
        button("file-submit", question.busy_label(), kind).opacity(0.6)
    } else {
        button("file-submit", question.label(), kind)
            .on_click(on_click(cx, |shell, _, cx| shell.send_file_change(cx)))
    };
    let field = question.field().zip(ui.inputs.file_name.clone());
    let error = error.map(|error| {
        div()
            .debug_selector(|| "file-error".to_owned())
            .text_meta()
            .text_color(solid(theme().bad_text))
            .child(SharedString::from(error.to_owned()))
    });
    dialog(question.title())
        .debug_selector(|| "file-dialog".to_owned())
        .key_context(FORM_CONTEXT)
        .child(
            div()
                .text_body()
                .text_color(solid(theme().text2))
                .child(about),
        )
        // What is wrong with a name stands right below it.
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(6.0))
                .children(field.map(|((label, _), input)| field_label(label, input)))
                .children(error),
        )
        .child(
            dialog_footer()
                // The change goes on without the dialog.
                .child(close(
                    if busy { "Close" } else { "Cancel" },
                    cancel_focus,
                    cx,
                ))
                .child(send),
        )
}

fn preview(open: &Preview, cancel_focus: &FocusHandle, cx: &Context<DesktopShell>) -> Div {
    let body = match &open.answer {
        None => instead("Loading"),
        Some(Err(reason)) => instead(reason.clone()),
        Some(Ok(text)) if text.lines.is_empty() => instead("This file is empty."),
        Some(Ok(text)) => lines(text, cx),
    };
    let cut_at = match &open.answer {
        Some(Ok(text)) => text.cut_at,
        _ => None,
    };
    dialog(file_name(&open.path).to_owned())
        .debug_selector(|| "file-preview-dialog".to_owned())
        .w(px(PREVIEW_WIDTH))
        .child(body)
        .children(cut_at.map(|bytes| {
            div()
                .text_meta()
                .child(format!("The first {}", size_words(bytes)))
        }))
        .child(dialog_footer().child(close("Close", cancel_focus, cx)))
}

/// What stands in place of the lines, under the title.
fn instead(words: impl Into<SharedString>) -> Div {
    div()
        .text_body()
        .text_color(solid(theme().text2))
        .child(words.into())
}

/// Only the lines in view are built.
fn lines(text: &PreviewText, cx: &Context<DesktopShell>) -> Div {
    let build = |shell: &mut DesktopShell,
                 range: Range<usize>,
                 _: &mut Window,
                 _: &mut Context<DesktopShell>| {
        let Some(Dialog::File(open)) = &shell.state.dialog else {
            return Vec::new();
        };
        let FileDialog::Preview(Preview {
            answer: Some(Ok(text)),
            ..
        }) = &**open
        else {
            return Vec::new();
        };
        let line = |line: &String| {
            div()
                .h(px(18.0))
                .px(px(12.0))
                .text_mono()
                .whitespace_nowrap()
                .child(SharedString::from(line.clone()))
        };
        let lines = text.lines.get(range).unwrap_or_default();
        lines.iter().map(line).collect()
    };
    div()
        .flex()
        .flex_col()
        .max_h(px(PREVIEW_HEIGHT))
        .py(px(8.0))
        .rounded(px(8.0))
        .bg(solid(theme().sunk))
        .overflow_hidden()
        .child(
            uniform_list("file-preview-lines", text.lines.len(), cx.processor(build))
                .with_sizing_behavior(ListSizingBehavior::Infer)
                .with_horizontal_sizing_behavior(ListHorizontalSizingBehavior::Unconstrained)
                .with_width_from_item(Some(text.longest))
                .w_full()
                .min_h(px(0.0))
                .flex_shrink_1(),
        )
}
