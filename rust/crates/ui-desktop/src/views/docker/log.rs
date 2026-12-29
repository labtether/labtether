//! The output of one container.

use gpui::{
    AnyElement, Context, Div, IntoElement, ParentElement, StatefulInteractiveElement, Styled,
    Window, div, list, px,
};
use labtether_ui_kit::{
    TextStyles, Tone, note, quiet_button, secondary_button, segment, segments, sheet, solid,
    status_dot, theme,
};
use labtether_ui_state::docker::{LOG_TAILS, LogLine, LogState, LogView};

use crate::DesktopShell;
use crate::clock::Clock;
use crate::views::parts::on_click;
use crate::views::{PageView, Ui};

pub(super) fn render(ui: &Ui, log: &LogView, cx: &Context<DesktopShell>) -> PageView {
    let body = if log.shown_count() == 0 {
        let words = match (&log.state, log.is_searching()) {
            (LogState::Connecting, _) => "Loading",
            (_, true) => "No matches",
            (_, false) => "No lines yet",
        };
        PageView::new(sheet().child(note(words)))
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
    body.toolbar(toolbar(ui, log, cx))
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

fn toolbar(ui: &Ui, log: &LogView, cx: &Context<DesktopShell>) -> Div {
    let back = quiet_button("log-close", "Back")
        .on_click(on_click(cx, |shell, _, cx| shell.close_container_log(cx)));
    let (tone, words) = match &log.state {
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
    let name = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(12.0))
        .child(back)
        .child(
            div()
                .text_head()
                .child(format!("{} on {}", log.key.name, log.host_name)),
        )
        .child(status_dot(tone))
        .child(div().flex_1().min_w(px(0.0)).text_meta().child(words));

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
    let tools = div()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap(px(12.0))
        .child(div().w(px(240.0)).child(ui.docker.search.clone()))
        .child(div().flex_1())
        .children(follow)
        .child(div().text_meta().child("Last lines"))
        .child(segments().children(tail))
        .child(times)
        .child(pause);
    div()
        .flex()
        .flex_col()
        .gap(px(12.0))
        .child(name)
        .child(tools)
}
