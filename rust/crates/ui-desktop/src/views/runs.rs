//! How a run went that somebody started here: the steps, and what the devices printed.

use gpui::{
    Div, InteractiveElement, ParentElement, SharedString, StatefulInteractiveElement, Styled, div,
    prelude::FluentBuilder, px,
};
use labtether_ui_kit::{TextStyles, Tone, note, solid, theme};
use labtether_ui_state::{RunReport, RunStatus, RunStep};

use super::Ui;
use super::parts::{DOT, row_end, state_word};

const OUTPUT_HEIGHT: f32 = 160.0;

/// "Ran 08:10", "Failed Mon 08:10" or "Running". `never` is said when there was no run.
pub(super) fn last_run(
    ui: &Ui,
    status: Option<RunStatus>,
    unix: Option<i64>,
    never: Option<&'static str>,
) -> Div {
    let time = unix.map(|unix| ui.clock.short(unix));
    match (status, time) {
        (Some(status @ (RunStatus::Queued | RunStatus::Running)), _) => row_end(status.label()),
        (Some(RunStatus::Failed), time) => state_word(
            Tone::Bad,
            format!("Failed {}", time.unwrap_or_default())
                .trim_end()
                .to_owned(),
        ),
        (_, Some(time)) => row_end(format!("Ran {time}")),
        (Some(RunStatus::Succeeded), None) => row_end("Ran"),
        (None, None) => row_end(never.unwrap_or_default()),
    }
}

/// The time of the last run, unless the report of a run from here says it already.
pub(super) fn last_run_time(ui: &Ui, id: &str, unix: Option<i64>) -> Option<String> {
    let has_report = ui.state.automation.reports.contains_key(id);
    unix.filter(|_| !has_report)
        .map(|unix| ui.clock.short(unix))
}

/// The steps of the run that was started here, or why the last one failed.
pub(super) fn report(ui: &Ui, id: &str, running: bool, last_error: Option<&str>) -> Div {
    let block = div().flex().flex_col().gap(px(8.0));
    if running {
        return block.child(note("Running").px(px(0.0)));
    }
    let Some(report) = ui.state.automation.reports.get(id) else {
        return block.children(last_error.map(problem));
    };
    block
        .child(div().text_micro().child(run_words(ui, report)))
        .children(
            report
                .steps
                .iter()
                .enumerate()
                .map(|(index, step)| run_step(index, step)),
        )
}

fn run_words(ui: &Ui, report: &RunReport) -> String {
    format!(
        "{} {}",
        report.status.label(),
        ui.clock.short(report.at_unix)
    )
}

fn problem(text: impl Into<SharedString>) -> Div {
    div()
        .text_meta()
        .text_color(solid(theme().bad_text))
        .child(text.into())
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
        .children(step.error.clone().map(problem))
        .when(!step.output.is_empty(), |block| {
            block.child(
                div()
                    .id(SharedString::from(format!("run-output-{index}")))
                    .debug_selector(move || format!("run-output-{index}"))
                    .max_h(px(OUTPUT_HEIGHT))
                    .overflow_y_scroll()
                    .p(px(8.0))
                    .rounded(px(6.0))
                    .bg(solid(theme().sunk))
                    .text_mono()
                    .child(step.output.clone()),
            )
        })
}
