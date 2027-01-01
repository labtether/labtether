//! The files on their way, above the list. A file that is in the way can be replaced here.

use gpui::{
    Context, Div, InteractiveElement, ParentElement, Stateful, StatefulInteractiveElement, Styled,
    div, prelude::FluentBuilder, px,
};
use labtether_ui_kit::{
    Icon, TextStyles, Tone, icon_button, icon_tile, meter, secondary_button, sheet, small, solid,
    tall_row, theme,
};
use labtether_ui_state::files::{FileTransfer, TransferState, TransferWay, parent};

use super::super::Ui;
use super::super::device_rows::problem_words;
use super::super::parts::{DOT, on_click, row_end};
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
    let stop = || {
        small(secondary_button(format!("transfer-stop-{id}"), "Cancel"))
            .on_click(on_click(cx, move |shell, _, cx| {
                shell.stop_transfer(id, cx)
            }))
    };
    let (tone, words) = words(ui, transfer);
    let row = tall_row(format!("transfer-{id}"))
        .child(icon_tile(Icon::File, 32.0, tone))
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w(px(0.0))
                .py(px(4.0))
                .child(div().text_name().truncate().child(transfer.name.clone()))
                // A reason is there to be read, so it may take a second line.
                .child(div().text_meta().child(problem_words(tone).child(words))),
        );
    match transfer.state {
        TransferState::Waiting => row.child(stop()),
        TransferState::Running => row.child(progress(transfer)).child(stop()),
        TransferState::Stopping => row,
        TransferState::Done(_) => row.child(dismiss()),
        TransferState::Exists => row
            .child(repeat("replace", "Replace", true))
            .child(dismiss()),
        TransferState::Failed(_) => {
            let overwrite = transfer.way == TransferWay::Download;
            row.child(repeat("retry", "Retry", overwrite))
                .child(dismiss())
        }
    }
}

/// "To nas01, 1.2 GB of 4.7 GB", or what went wrong.
fn words(ui: &Ui, transfer: &FileTransfer) -> (Tone, String) {
    let device = &transfer.device;
    let (place, done) = match transfer.way {
        TransferWay::Upload => (format!("To {device}"), format!("Uploaded to {device}")),
        TransferWay::Download => (
            format!("From {device}"),
            format!("Downloaded from {device}"),
        ),
    };
    match &transfer.state {
        TransferState::Waiting => (Tone::Neutral, format!("{place}{DOT}Waiting")),
        TransferState::Running => {
            let progress = transfer.progress_words();
            (Tone::Neutral, format!("{place}{DOT}{progress}"))
        }
        TransferState::Stopping => (Tone::Neutral, format!("{place}{DOT}Stopping")),
        TransferState::Done(unix) => {
            let time = ui.clock.short(*unix);
            (Tone::Neutral, format!("{done} at {time}"))
        }
        TransferState::Exists => {
            let folder = parent(&transfer.path);
            let words = format!("{folder} on {device} has a file with this name");
            (Tone::Warn, words)
        }
        TransferState::Failed(reason) => (Tone::Bad, format!("Did not arrive. {reason}")),
    }
}

fn progress(transfer: &FileTransfer) -> Div {
    let percent = f64::from(transfer.share()) * 100.0;
    div()
        .flex()
        .flex_none()
        .flex_row()
        .items_center()
        .gap(px(10.0))
        .child(meter(percent, Tone::Neutral).w(px(120.0)))
        .child(
            row_end(format!("{percent:.0}%"))
                .w(px(40.0))
                .text_color(solid(theme().text2)),
        )
}
