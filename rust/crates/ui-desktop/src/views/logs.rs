//! Logs of all devices, newest first.

use gpui::{
    Context, Div, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, div, px,
};
use labtether_ui_kit::{
    Icon, TextStyles, Tone, empty_state, icon_button, list_row, secondary_button, segment,
    segments, solid, theme,
};
use labtether_ui_state::{LogLevelFilter, LogRow};

use super::long_list::{Row, different_rows};
use super::parts::{device_link_in_row, no_rows, on_click, row_dot};
use super::{PageView, Ui};
use crate::DesktopShell;

pub(super) fn render(ui: &Ui, cx: &Context<DesktopShell>) -> PageView {
    let logs = &ui.state.access.logs;
    let empty = || {
        if logs.rows().filter().is_active() {
            empty_state("No matches", "").child(
                secondary_button("logs-show-all", "Show all").on_click(on_click(
                    cx,
                    |shell, _, cx| {
                        let logs = &mut shell.state.access.logs;
                        logs.set_level(LogLevelFilter::All);
                        logs.set_device(None);
                        logs.set_query("");
                        shell
                            .inputs
                            .logs_filter
                            .update(cx, |input, cx| input.set_text("", cx));
                        cx.notify();
                    },
                )),
            )
        } else {
            empty_state("No logs yet", "")
        }
    };
    let words = logs.paused_unix.map_or_else(String::new, |since| {
        format!("Paused at {}", ui.clock.short(since))
    });
    let log_row: Row = |ui, index, cx| {
        let entry = ui.state.access.logs.rows().shown_at(index)?;
        Some(row(ui, entry, cx).into_any_element())
    };
    let page = if logs.rows().shown_count() == 0 {
        PageView::new(no_rows(ui, empty, cx))
    } else {
        different_rows(ui, ui.logs_list, logs.rows(), log_row, cx)
    };
    page.action(div().text_meta().child(words))
        .toolbar(toolbar(ui, cx))
}

fn toolbar(ui: &Ui, cx: &Context<DesktopShell>) -> Div {
    let logs = &ui.state.access.logs;
    let choice = |id: &'static str, filter: LogLevelFilter| {
        segment(id, filter.label(), logs.rows().filter().level == filter).on_click(on_click(
            cx,
            move |shell, _, cx| {
                shell.state.access.logs.set_level(filter);
                cx.notify();
            },
        ))
    };
    let pause = if logs.is_paused() { "Resume" } else { "Pause" };
    div()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap(px(12.0))
        .child(div().w(px(300.0)).child(ui.inputs.logs_filter.clone()))
        .children(logs.rows().filter().device.as_ref().map(|device| {
            let clear = icon_button("logs-all-devices", Icon::Close, "Show all devices").on_click(
                on_click(cx, |shell, _, cx| {
                    shell.state.access.logs.set_device(None);
                    cx.notify();
                }),
            );
            div()
                .debug_selector(|| "logs-device".to_owned())
                .flex()
                .flex_row()
                .items_center()
                .gap(px(4.0))
                .h(px(32.0))
                .pl(px(11.0))
                .pr(px(2.0))
                .rounded(px(8.0))
                .bg(solid(theme().selected))
                .text_body()
                .child(device.name.clone())
                .child(clear)
        }))
        .child(div().flex_1())
        .child(
            segments()
                .child(choice("logs-filter-all", LogLevelFilter::All))
                .child(choice("logs-filter-warn", LogLevelFilter::Warn))
                .child(choice("logs-filter-error", LogLevelFilter::Error)),
        )
        .child(
            secondary_button("logs-toggle-pause", pause).on_click(on_click(cx, |shell, _, cx| {
                let now = crate::Clock::system().now_unix();
                let logs = &mut shell.state.access.logs;
                logs.paused_unix = logs.paused_unix.is_none().then_some(now);
                if !logs.is_paused() {
                    shell.refresh(cx);
                }
                cx.notify();
            })),
        )
}

fn row(ui: &Ui, entry: &LogRow, cx: &Context<DesktopShell>) -> impl IntoElement {
    let tone = match () {
        () if LogLevelFilter::Error.matches(&entry.level) => Tone::Bad,
        () if LogLevelFilter::Warn.matches(&entry.level) => Tone::Warn,
        () => Tone::Ok,
    };
    let message = div()
        .flex_1()
        .min_w(px(0.0))
        .text_mono()
        .child(SharedString::from(entry.message.clone()));
    let id = &entry.id;
    // Long messages wrap. Cutting them off would hide the part that matters.
    list_row(format!("log-row-{id}"))
        .items_start()
        .min_h(px(31.0))
        .py(px(5.0))
        .child(div().pt(px(5.0)).child(row_dot(tone)))
        .child(
            div()
                .flex_none()
                .w(px(108.0))
                .text_mono()
                .text_color(solid(theme().text3))
                .child(ui.clock.log(entry.recorded_unix)),
        )
        .child(
            div()
                .flex_none()
                .w(px(96.0))
                .text_meta()
                .text_color(solid(theme().text))
                .child(device_link_in_row(
                    ui,
                    format!("log-device-{id}"),
                    &entry.asset_id,
                    &entry.asset_name,
                    cx,
                )),
        )
        .child(
            div()
                .flex_none()
                .w(px(76.0))
                .text_meta()
                .truncate()
                .child(entry.source.clone()),
        )
        .child(match tone {
            Tone::Warn | Tone::Bad => message.text_color(solid(tone.word())),
            Tone::Ok | Tone::Neutral => message,
        })
}
