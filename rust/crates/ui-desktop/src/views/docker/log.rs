//! The output of one container.

use gpui::{
    AnyElement, Context, Div, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, Window, div, list, px,
};
use labtether_ui_kit::{
    Icon, TextStyles, Tone, empty_state, icon, note, quiet_link, secondary_button, segment,
    segments, sheet, solid, theme,
};
use labtether_ui_state::docker::{LOG_TAILS, LogLine, LogState, LogView};

use crate::DesktopShell;
use crate::clock::Clock;
use crate::views::parts::{DOT, on_click, state_word};
use crate::views::services::logo_tile;
use crate::views::{PageView, Ui};

pub(super) fn render(ui: &Ui, log: &LogView, cx: &Context<DesktopShell>) -> PageView {
    let mut page = if log.shown_count() == 0 {
        PageView::new(sheet().child(match (&log.state, log.is_searching()) {
            (LogState::Connecting, _) => note("Loading"),
            (_, true) => empty_state("No matches", ""),
            (_, false) => empty_state("No log lines", ""),
        }))
    } else {
        let clock = ui.clock.clone();
        let row = move |shell: &mut DesktopShell,
                        index: usize,
                        _: &mut Window,
                        _: &mut Context<DesktopShell>| {
            let log = shell.state().infra.docker.log.as_ref();
            let line = log.and_then(|log| Some((log.shown_at(index)?, log.times)));
            line.map_or_else(
                || div().into_any_element(),
                |(line, times)| row(line, times, &clock),
            )
        };
        let rows = list(ui.docker.log_list.clone(), cx.processor(row));
        PageView::filling(
            sheet()
                .flex_1()
                .min_h(px(0.0))
                .child(rows.w_full().flex_1()),
        )
    };
    page.heading = Some(heading(ui, log, cx));
    page.toolbar(toolbar(ui, log, cx))
}

fn row(line: &LogLine, times: bool, clock: &Clock) -> AnyElement {
    // A line without a time comes from the app, such as "120 lines left out".
    let color = if line.time.is_empty() {
        theme().text3
    } else {
        theme().text
    };
    let time = (times && !line.time.is_empty()).then(|| {
        let time = line.unix.map(|secs| clock.log(secs));
        div()
            .flex_none()
            .w(px(108.0))
            .text_color(solid(theme().text3))
            .child(time.unwrap_or_default())
    });
    div()
        .flex()
        .flex_row()
        .w_full()
        .gap(px(12.0))
        .px(px(11.0))
        .py(px(1.0))
        .text_mono()
        .children(time)
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                // An empty line is as high as any other.
                .min_h(px(18.0))
                .text_color(solid(color))
                .child(line.text.clone()),
        )
        .into_any_element()
}

/// "Containers > grafana", with its host and how the log does after it.
fn heading(ui: &Ui, log: &LogView, cx: &Context<DesktopShell>) -> Div {
    let back = quiet_link("log-close", "Containers")
        .on_click(on_click(cx, |shell, _, cx| shell.close_container_log(cx)));
    let (tone, state) = match &log.state {
        LogState::Connecting => (Tone::Neutral, "Connecting".to_owned()),
        LogState::Live => (Tone::Ok, "Live".to_owned()),
        LogState::Paused(since) => {
            let since = ui.clock.short(*since);
            (Tone::Neutral, format!("Paused at {since}"))
        }
        LogState::Ended { reason, unix } => {
            let reason = reason.trim_end_matches('.');
            (Tone::Bad, format!("{reason}, {}", ui.clock.short(*unix)))
        }
    };
    let mut containers = ui.state.infra.containers.iter();
    let image = containers.find(|container| log.key.names(container));
    let image = image.map_or("", |container| &*container.image);
    div()
        .debug_selector(|| "container-log".to_owned())
        .flex()
        .flex_none()
        .flex_row()
        .items_center()
        .gap(px(8.0))
        .min_h(px(32.0))
        .child(
            div()
                .flex_none()
                .text_title()
                .text_color(solid(theme().text3))
                .child(back),
        )
        .child(icon(Icon::Right, 16.0, solid(theme().text3)))
        .child(logo_tile([image, &*log.key.name], Icon::Containers, 32.0, tone).mx(px(2.0)))
        .child(
            div()
                .min_w(px(0.0))
                .text_title()
                .truncate()
                .child(log.key.name.clone()),
        )
        .child(
            state_word(tone, format!("{}{DOT}{state}", log.host_name))
                .pl(px(4.0))
                .flex_1()
                .min_w(px(0.0))
                .truncate(),
        )
}

fn toolbar(ui: &Ui, log: &LogView, cx: &Context<DesktopShell>) -> Div {
    let tail = LOG_TAILS.map(|tail| {
        let label = match tail {
            2_000 => "2,000".to_owned(),
            tail => tail.to_string(),
        };
        segment(format!("log-tail-{tail}"), label, log.tail == tail)
            .on_click(on_click(cx, move |shell, _, cx| {
                shell.set_log_tail(tail, cx)
            }))
    });
    let times = if log.times {
        "Hide times"
    } else {
        "Show times"
    };
    let times = secondary_button("log-times", times)
        .on_click(on_click(cx, |shell, _, cx| shell.toggle_log_times(cx)));
    let pause = if log.is_reading() { "Pause" } else { "Resume" };
    let pause = secondary_button("log-pause", pause)
        .on_click(on_click(cx, |shell, _, cx| shell.toggle_log_pause(cx)));
    let is_following = ui.docker.log_list.is_following_tail() || log.shown_count() == 0;
    let follow = (!is_following).then(|| {
        secondary_button("log-follow", "Follow")
            .on_click(on_click(cx, |shell, _, cx| shell.follow_log(cx)))
    });
    div()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap(px(12.0))
        .child(
            div()
                .flex_1()
                .min_w(px(150.0))
                .max_w(px(300.0))
                .child(ui.docker.search.clone()),
        )
        .child(
            div()
                .flex()
                .flex_none()
                .flex_row()
                .items_center()
                .gap(px(12.0))
                .ml_auto()
                .children(follow)
                .child(div().text_meta().child("Last lines"))
                .child(segments().children(tail))
                .child(times)
                .child(pause),
        )
}
