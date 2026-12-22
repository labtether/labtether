//! The overview of a device: one chart for each measurement.

use gpui::{Div, ParentElement, Styled, div, px};
use labtether_ui_kit::{LineChart, chart_card};
use labtether_ui_state::NodeRecord;
use labtether_ui_state::device_details::MetricHistoryRecord;

use super::Ui;
use super::measured::{Measure, breach_tone, latest};

/// A chart keeps a line together over this many missing steps.
const JOINED_STEPS: i64 = 3;

pub(super) fn render(ui: &Ui, node: &NodeRecord, history: &MetricHistoryRecord) -> Div {
    let cards = Measure::ALL.into_iter().map(|measure| {
        let points = history.series.get(measure.name());
        let points = points.filter(|points| !points.is_empty());
        let (value, color) = readout(ui, node, measure, points.and_then(|points| points.last()));
        let chart = points.map(|points| chart(ui, measure, points.clone(), history));
        chart_card(measure.label(), value, color, chart)
            .flex_1()
            .flex_basis(px(300.0))
            .min_w(px(280.0))
    });
    div()
        .flex()
        .flex_row()
        .flex_wrap()
        .flex_none()
        .gap(px(16.0))
        .children(cards)
}

/// The value now, in the colour of the alert rule it breaks. A device that is away has only
/// its last value, with the time.
fn readout(
    ui: &Ui,
    node: &NodeRecord,
    measure: Measure,
    last: Option<&(i64, f64)>,
) -> (String, Option<labtether_ui_kit::Rgb>) {
    let now = node.metrics.as_ref().filter(|_| node.connected);
    let measured = now.and_then(|now| measure.value(now));
    if measured.is_none()
        && let Some(&(time, value)) = last
    {
        let words = format!("{} at {}", measure.write(value), ui.clock.short(time));
        return (words, None);
    }
    let words = latest(node, measure).unwrap_or_else(|| "No data".to_owned());
    let color = measure
        .breach(node)
        .map(|breach| breach_tone(breach).word());
    (words, color.filter(|_| measured.is_some()))
}

fn chart(
    ui: &Ui,
    measure: Measure,
    points: Vec<(i64, f64)>,
    history: &MetricHistoryRecord,
) -> LineChart {
    let highest = points.iter().map(|point| point.1).fold(0.0, f64::max);
    let top = measure.top(highest);
    LineChart {
        points,
        from: history.from_unix,
        to: history.to_unix,
        top,
        gap: JOINED_STEPS * history.step_secs,
        labels: [top, top / 2.0].map(|value| measure.write(value).into()),
        times: [history.from_unix, history.to_unix].map(|time| ui.clock.short(time).into()),
    }
}
