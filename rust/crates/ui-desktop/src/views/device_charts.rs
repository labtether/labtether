//! The overview of a device: one chart for each measurement.

use gpui::{Div, ParentElement, Styled, div, px};
use labtether_ui_kit::{LineChart, chart_card, empty_state, sheet};
use labtether_ui_state::NodeRecord;
use labtether_ui_state::device_details::MetricHistoryRecord;

use super::Ui;
use super::measured::{Measure, breach_tone, latest};

/// A chart keeps a line together over this many missing steps.
const JOINED_STEPS: i64 = 3;

/// Between two charts.
const GAP: f32 = 16.0;
/// Below this the labels of a chart take too much of it.
const MIN_WIDTH: f32 = 280.0;

/// The charts on a place that is `width` wide. What the device cannot measure has none.
pub(super) fn render(ui: &Ui, node: &NodeRecord, history: &MetricHistoryRecord, width: f32) -> Div {
    let cards: Vec<Div> = Measure::ALL
        .into_iter()
        .filter_map(|measure| card(ui, node, history, measure))
        .collect();
    if cards.is_empty() {
        return sheet().child(empty_state("No measurements yet", ""));
    }
    let columns = ((width + GAP) / (MIN_WIDTH + GAP)).floor().clamp(1.0, 3.0);
    div()
        .grid()
        .grid_cols(columns as u16)
        .flex_none()
        .gap(px(GAP))
        .children(cards)
}

fn card(
    ui: &Ui,
    node: &NodeRecord,
    history: &MetricHistoryRecord,
    measure: Measure,
) -> Option<Div> {
    let points = history.series.get(measure.name());
    let points = points.filter(|points| !points.is_empty());
    let now = node.metrics.as_ref().and_then(|now| measure.value(now));
    if points.is_none() && now.is_none() {
        return None;
    }
    let (value, color) = readout(ui, node, measure, points.and_then(|points| points.last()));
    let chart = points.map(|points| chart(ui, measure, points.clone(), history));
    Some(chart_card(measure.label(), value, color, chart).min_w(px(0.0)))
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
