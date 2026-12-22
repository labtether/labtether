//! The files on their way, above the list. A file that is in the way can be replaced here.

use gpui::{
    Context, Div, InteractiveElement, ParentElement, Stateful, StatefulInteractiveElement, Styled,
    div, prelude::FluentBuilder, px, relative,
};
use labtether_ui_kit::{
    Icon, Tone, icon_button, list_row, secondary_button, sheet, small, solid, theme,
};
use labtether_ui_state::files::{FileTransfer, TransferState, TransferWay};

use super::super::Ui;
use super::super::parts::{on_click, one_line, row_end, state_word};
use crate::DesktopShell;

/// The list of files needs the room.
const SHOWN: usize = 4;

/// What needs a person first, then what is going on.
fn rank(transfer: &FileTransfer) -> u8 {
    match transfer.state {
        TransferState::Exists | TransferState::Failed(_) => 0,
        TransferState::Running | TransferState::Stopping => 1,
        TransferState::Waiting => 2,
        TransferState::Done(_) => 3,
    }
}

pub(super) fn render(ui: &Ui, cx: &Context<DesktopShell>) -> Option<Div> {
    let all = &ui.state.access.files.transfers;
    if all.is_empty() {
        return None;
    }
    let mut order: Vec<&FileTransfer> = all.iter().collect();
    order.sort_by_key(|transfer| rank(transfer));
    let more = order.len().saturating_sub(SHOWN);
    let is_done = |it: &&FileTransfer| matches!(it.state, TransferState::Done(_));
    // One of them has its own button.
    let several_done = all.iter().filter(is_done).count() > 1;
    let rows = order.into_iter().take(SHOWN).map(|it| row(ui, it, cx));
    let clear = small(secondary_button("transfers-clear", "Clear finished"));
    let clear = clear.on_click(on_click(cx, |shell, _, cx| {
        shell.state.access.files.clear_done();
        cx.notify();
    }));
    Some(
        sheet()
            .debug_selector(|| "transfers".to_owned())
            .children(rows)
            .when(more > 0 || several_done, |sheet| {
                sheet.child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .min_h(px(36.0))
                        .px(px(12.0))
                        .child(row_end(if more > 0 {
                            format!("{more} more")
                        } else {
                            String::new()
                        }))
                        .when(several_done, |row| row.child(clear)),
                )
            }),
    )
}

fn row(ui: &Ui, transfer: &FileTransfer, cx: &Context<DesktopShell>) -> Stateful<Div> {
    let id = transfer.id;
    let device = &transfer.device;
    let place = match transfer.way {
        TransferWay::Upload => format!("to {device}"),
        TransferWay::Download => format!("from {device}"),
    };
    let row = list_row(format!("transfer-{id}"));
    let repeat = |name: &'static str, label: &'static str, overwrite: bool| {
        small(secondary_button(format!("transfer-{name}-{id}"), label))
            .on_click(on_click(cx, move |shell, _, cx| {
                shell.repeat_transfer(id, overwrite, cx)
            }))
    };
    let dismiss = || {
        icon_button(format!("transfer-dismiss-{id}"), Icon::Close, "Dismiss")
            .on_click(on_click(cx, move |shell, _, cx| {
                shell.dismiss_transfer(id, cx)
            }))
    };
    let name = || one_line(transfer.name.clone(), place.clone());
    match &transfer.state {
        TransferState::Waiting | TransferState::Running => row
            .child(name())
            .when(transfer.state == TransferState::Running, |row| {
                row.child(bar(transfer.share()))
                    .child(row_end(transfer.progress_words()))
            })
            .when(transfer.state == TransferState::Waiting, |row| {
                row.child(row_end("Waiting"))
            })
            .child(
                small(secondary_button(format!("transfer-stop-{id}"), "Cancel")).on_click(
                    on_click(cx, move |shell, _, cx| shell.stop_transfer(id, cx)),
                ),
            ),
        TransferState::Stopping => row.child(name()).child(row_end("Stopping")),
        TransferState::Done(unix) => {
            let word = match transfer.way {
                TransferWay::Upload => "Uploaded",
                TransferWay::Download => "Downloaded",
            };
            let words = format!("{word} at {}", ui.clock.short(*unix));
            row.child(name()).child(row_end(words)).child(dismiss())
        }
        TransferState::Exists => {
            let words = format!("{} is on {device} already.", transfer.path);
            let words = state_word(Tone::Warn, words).flex_1().min_w(px(0.0));
            row.child(words.truncate())
                .child(repeat("replace", "Replace", true))
                .child(dismiss())
        }
        TransferState::Failed(reason) => {
            let words = format!("{} did not arrive. {reason}", transfer.name);
            let words = state_word(Tone::Bad, words)
                .flex_1()
                .min_w(px(0.0))
                .whitespace_normal();
            row.child(words)
                .child(repeat(
                    "retry",
                    "Retry",
                    transfer.way == TransferWay::Download,
                ))
                .child(dismiss())
        }
    }
}

fn bar(share: f32) -> Div {
    let theme = theme();
    div()
        .flex_none()
        .w(px(140.0))
        .h(px(4.0))
        .rounded(px(2.0))
        .bg(solid(theme.track))
        .overflow_hidden()
        .child(
            div()
                .h_full()
                .w(relative(share.clamp(0.0, 1.0)))
                .rounded(px(2.0))
                .bg(solid(theme.accent)),
        )
}
