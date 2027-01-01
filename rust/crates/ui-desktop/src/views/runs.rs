//! How actions and schedules ran: the last run in a row, and the steps with what the devices
//! printed.

use std::iter;

use gpui::{
    Div, InteractiveElement, ParentElement, SharedString, Stateful, StatefulInteractiveElement,
    Styled, div, prelude::FluentBuilder, px,
};
use labtether_ui_kit::{TextStyles, Tone, key_value, solid, theme, two_lines};
use labtether_ui_state::{ActionItem, HubAction, RunReport, RunStatus, RunStep, StepRecord};

use super::Ui;
use super::device_rows::problem_words;
use super::frame::PANEL_WIDTH;
use super::parts::{DOT, row_end, state_word};

const OUTPUT_HEIGHT: f32 = 160.0;
/// A list beside its details can be too narrow for a time in every row. The details have it.
pub(super) const WITH_TIMES: f32 = 420.0;

/// How wide the rows are beside the details, if those are open.
pub(super) fn list_width(ui: &Ui, has_panel: bool) -> f32 {
    ui.page_width - if has_panel { PANEL_WIDTH } else { 0.0 }
}

/// The name of an action, a schedule or a webhook, and below it what it does. Why it failed the
/// last time takes the place of that line.
pub(super) fn named(name: &str, detail: String, failure: Option<String>) -> Div {
    let detail = match failure {
        Some(why) => problem_words(Tone::Bad).truncate().child(why),
        None => div().truncate().child(detail),
    };
    two_lines(SharedString::from(name.to_owned()), detail)
}

/// "Failed Mon 08:10 \u{b7} No space left on device", in one line.
pub(super) fn failure(ui: &Ui, unix: Option<i64>, reasons: &[Option<&str>]) -> String {
    let time = unix.map(|unix| ui.clock.short(unix));
    let failed = iter::once("Failed").chain(time.as_deref());
    let failed = failed.collect::<Vec<_>>().join(" ");
    let reasons = reasons
        .iter()
        .flatten()
        .filter_map(|why| why.lines().next());
    iter::once(&*failed)
        .chain(reasons.map(|why| why.trim_end_matches('.')))
        .collect::<Vec<_>>()
        .join(DOT)
}

/// How the last run went. One that was started here and has no answer yet runs still.
pub(super) fn status_now(ui: &Ui, run: &HubAction, last: Option<RunStatus>) -> Option<RunStatus> {
    if ui.state.is_pending(run) {
        Some(RunStatus::Running)
    } else {
        last
    }
}

/// "Ran 08:10" or "Running". A failed run stands in the line below the name instead. `never` is
/// said when there was no run.
pub(super) fn last_run(
    ui: &Ui,
    status: Option<RunStatus>,
    unix: Option<i64>,
    never: &'static str,
) -> Div {
    match (status, unix) {
        (Some(RunStatus::Failed), _) => div(),
        (Some(status @ (RunStatus::Queued | RunStatus::Running)), _) => row_end(status.label()),
        (_, Some(unix)) => row_end(format!("Ran {}", ui.clock.short(unix))),
        (Some(RunStatus::Succeeded), None) => row_end("Ran"),
        (None, None) => row_end(never),
    }
}

/// When it ran last, and whether that failed. Nothing when the report of a run from here says it
/// already.
pub(super) fn last_run_line(
    ui: &Ui,
    id: &str,
    status: Option<RunStatus>,
    unix: Option<i64>,
) -> Option<Div> {
    if let Some(status @ (RunStatus::Queued | RunStatus::Running)) = status {
        return Some(key_value("Last run", status.label()));
    }
    if ui.state.automation.reports.contains_key(id) {
        return None;
    }
    let failed = status == Some(RunStatus::Failed);
    let words = if failed {
        problem_words(Tone::Bad).child(failure(ui, unix, &[]))
    } else {
        div().child(ui.clock.short(unix?))
    };
    Some(key_value("Last run", words))
}

/// What an action does, before it has run from here.
pub(super) fn steps(ui: &Ui, action: &ActionItem) -> Div {
    let step = |(index, step): (usize, &StepRecord)| {
        // The Hub calls a step without a name like its command.
        let is_named = !step.command.starts_with(&step.name);
        let name = is_named.then_some(&*step.name);
        let target = ui.state.target_name(&step.target);
        let words: Vec<_> = name.into_iter().chain([target]).collect();
        div()
            .flex()
            .flex_col()
            .gap(px(4.0))
            .child(div().text_body().truncate().child(words.join(DOT)))
            .child(code(format!("step-command-{index}"), &step.command))
    };
    block()
        .child(div().text_micro().child("Steps"))
        .children(action.steps.iter().enumerate().map(step))
}

/// The steps of the run that was started here, or why the last one failed.
pub(super) fn report(ui: &Ui, id: &str, last_error: Option<&str>) -> Option<Div> {
    let Some(report) = ui.state.automation.reports.get(id) else {
        return last_error.map(|why| block().child(problem(why)));
    };
    let steps = report.steps.iter().enumerate();
    Some(
        block()
            .child(div().text_micro().child(run_words(ui, report)))
            .children(steps.map(|(index, step)| run_step(index, step))),
    )
}

fn block() -> Div {
    div().flex().flex_col().gap(px(12.0))
}

/// A command, or what it printed. Long text scrolls.
fn code(id: String, text: &str) -> Stateful<Div> {
    let name = id.clone();
    div()
        .id(SharedString::from(id))
        .debug_selector(move || name)
        .max_h(px(OUTPUT_HEIGHT))
        .overflow_y_scroll()
        .p(px(8.0))
        .rounded(px(6.0))
        .bg(solid(theme().sunk))
        .text_mono()
        .child(text.to_owned())
}

fn run_words(ui: &Ui, report: &RunReport) -> String {
    format!(
        "{} {}",
        report.status.label(),
        ui.clock.short(report.at_unix)
    )
}

fn problem(text: &str) -> Div {
    div()
        .text_meta()
        .text_color(solid(theme().bad_text))
        .child(text.to_owned())
}

fn run_step(index: usize, step: &RunStep) -> Div {
    let (tone, word) = match step.status {
        None => (Tone::Neutral, "Skipped"),
        Some(RunStatus::Failed) => (Tone::Bad, "Failed"),
        Some(RunStatus::Succeeded) => (Tone::Neutral, "Done"),
        Some(status) => (Tone::Neutral, status.label()),
    };
    div()
        .flex()
        .flex_col()
        .gap(px(4.0))
        .child(
            div()
                .flex()
                .flex_row()
                .gap(px(8.0))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .text_body()
                        .truncate()
                        .child(format!("{}{DOT}{}", step.name, step.target)),
                )
                .child(state_word(tone, word)),
        )
        .children(step.error.as_deref().map(problem))
        .when(!step.output.is_empty(), |block| {
            block.child(code(format!("run-output-{index}"), &step.output))
        })
}
