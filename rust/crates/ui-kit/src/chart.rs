//! A quiet line chart: one hue, a faint grid, and a break where nothing was measured.

use gpui::{
    Bounds, Div, InteractiveElement, IntoElement, ParentElement, PathBuilder, Pixels, Point, Role,
    SharedString, StatefulInteractiveElement, Styled, Window, canvas, div, fill, point,
    prelude::FluentBuilder, px, size,
};

use crate::color::solid;
use crate::layout::sheet;
use crate::text::TextStyles;
use crate::tokens::{Rgb, theme};

const HEIGHT: f32 = 96.0;
/// Room for "400 MiB/s" right of the plot.
const LABELS_WIDTH: f32 = 68.0;

/// What a [`line_chart`] draws.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LineChart {
    /// Time and value, oldest first.
    pub points: Vec<(i64, f64)>,
    pub from: i64,
    pub to: i64,
    /// The value at the top line. The bottom line is zero.
    pub top: f64,
    /// Points further apart than this are not joined.
    pub gap: i64,
    /// Words at the top and the middle line.
    pub labels: [SharedString; 2],
    /// Words at both ends of the time line.
    pub times: [SharedString; 2],
}

/// A sheet with a name, the latest value and its chart. Without points it shows only `value`,
/// which then says why.
pub fn chart_card(
    name: impl Into<SharedString>,
    value: impl Into<SharedString>,
    value_color: Option<Rgb>,
    chart: Option<LineChart>,
) -> Div {
    let (name, value): (SharedString, SharedString) = (name.into(), value.into());
    let heading = div()
        .flex()
        .flex_col()
        .child(div().text_meta().child(name.clone()))
        .child(
            div()
                .text_readout()
                .when_some(value_color, |text, color| text.text_color(solid(color)))
                .when(chart.is_none(), |text| {
                    text.text_body().text_color(solid(theme().text3))
                })
                .child(value.clone()),
        );
    sheet()
        .debug_selector({
            let name = name.clone();
            move || format!("chart-{}", name.to_lowercase().replace(' ', "-"))
        })
        .p(px(16.0))
        .gap(px(12.0))
        .child(heading)
        .children(chart.map(|chart| line_chart(format!("{name}, {value}"), chart)))
}

/// The plot with its labels. `words` say the same to a screen reader.
pub fn line_chart(words: impl Into<SharedString>, chart: LineChart) -> impl IntoElement {
    let words: SharedString = words.into();
    let quiet = |text: &SharedString| div().text_micro().child(text.clone());
    let labels = div()
        .flex()
        .flex_col()
        .justify_between()
        .items_end()
        .flex_none()
        .w(px(LABELS_WIDTH))
        // The words stand beside their lines, not below them.
        .h(px(HEIGHT + 16.0))
        .children(chart.labels.iter().map(quiet))
        .child(div().text_micro().child("0"));
    let times = div()
        .flex()
        .flex_row()
        .justify_between()
        .pr(px(LABELS_WIDTH))
        .children(chart.times.iter().map(quiet));
    let plot = canvas(
        |_, _, _| {},
        move |bounds, (), window, _| paint(&chart, bounds, window),
    )
    .w_full()
    .h(px(HEIGHT));
    div()
        .id(words.clone())
        .role(Role::Image)
        .aria_label(words)
        .flex()
        .flex_col()
        .gap(px(4.0))
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .child(div().flex_1().min_w(px(0.0)).child(plot))
                .child(labels),
        )
        .child(times)
}

fn paint(chart: &LineChart, bounds: Bounds<Pixels>, window: &mut Window) {
    let line = |y: f32| {
        let origin = bounds.origin + point(px(0.0), bounds.size.height * y - px(1.0) * y);
        Bounds::new(origin, size(bounds.size.width, px(1.0)))
    };
    for y in [0.0, 0.5] {
        window.paint_quad(fill(line(y), solid(theme().chart_grid)));
    }
    window.paint_quad(fill(line(1.0), solid(theme().field_line)));
    let bottom = bounds.bottom();
    for run in chart.points.chunk_by(|a, b| b.0 - a.0 <= chart.gap) {
        let mut places: Vec<Point<Pixels>> =
            run.iter().map(|&at| place(chart, at, bounds)).collect();
        // One lonely point is a short line, or nobody would see it.
        if let [only] = places[..] {
            places = vec![
                only - point(px(1.0), px(0.0)),
                only + point(px(1.0), px(0.0)),
            ];
        }
        let mut area = PathBuilder::fill();
        let mut line = PathBuilder::stroke(px(1.5));
        area.move_to(point(places[0].x, bottom));
        line.move_to(places[0]);
        for &place in &places {
            area.line_to(place);
            line.line_to(place);
        }
        area.line_to(point(places[places.len() - 1].x, bottom));
        area.close();
        if let Ok(area) = area.build() {
            window.paint_path(area, solid(theme().chart_fill));
        }
        if let Ok(line) = line.build() {
            window.paint_path(line, solid(theme().chart));
        }
    }
}

fn place(chart: &LineChart, (time, value): (i64, f64), bounds: Bounds<Pixels>) -> Point<Pixels> {
    let part =
        |value: f64, whole: f64| (value / whole.max(f64::MIN_POSITIVE)).clamp(0.0, 1.0) as f32;
    let x = part((time - chart.from) as f64, (chart.to - chart.from) as f64);
    let y = 1.0 - part(value, chart.top);
    bounds.origin + point(bounds.size.width * x, bounds.size.height * y)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Risk: a value above the scale, or a time outside the window, is drawn over the text
    /// around the chart.
    #[test]
    fn every_point_stays_inside_the_plot() {
        let chart = LineChart {
            from: 1_000,
            to: 2_000,
            top: 100.0,
            ..LineChart::default()
        };
        let bounds = Bounds::new(point(px(10.0), px(20.0)), size(px(200.0), px(100.0)));
        for (at, expected) in [
            ((1_500, 50.0), (110.0, 70.0)),
            ((900, 140.0), (10.0, 20.0)),
            ((2_600, -5.0), (210.0, 120.0)),
        ] {
            let place = place(&chart, at, bounds);
            assert_eq!((f32::from(place.x), f32::from(place.y)), expected);
        }
    }
}
