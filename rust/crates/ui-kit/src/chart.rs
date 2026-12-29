//! A quiet line chart: one hue, a faint grid, and a break where nothing was measured.

use std::sync::{Arc, LazyLock, Mutex, PoisonError};

use gpui::{
    Bounds, Div, InteractiveElement, IntoElement, ParentElement, Path, PathBuilder, Pixels, Point,
    Role, SharedString, StatefulInteractiveElement, Styled, Window, canvas, div, fill, point,
    prelude::FluentBuilder, px, size,
};

use crate::color::{colors, solid};
use crate::layout::sheet;
use crate::text::TextStyles;
use crate::tokens::Rgb;

const HEIGHT: f32 = 96.0;
/// Room for "400 MiB/s" right of the plot.
const LABELS_WIDTH: f32 = 68.0;
const PATH_CACHE_CAPACITY: usize = 32;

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

#[derive(Clone, Copy, PartialEq, Eq)]
struct PathCacheKey {
    points_hash: u64,
    points_len: usize,
    from: i64,
    to: i64,
    top_bits: u64,
    gap: i64,
    origin_x: u32,
    origin_y: u32,
    width: u32,
    height: u32,
}

type CachedRuns = Arc<[(Option<Path>, Option<Path>)]>;

static PATH_CACHE: LazyLock<Mutex<Vec<(PathCacheKey, CachedRuns)>>> =
    LazyLock::new(|| Mutex::new(Vec::with_capacity(PATH_CACHE_CAPACITY)));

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
                    text.text_body().text_color(colors().text3)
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
    let palette = colors();
    let line = |y: f32| {
        let origin = bounds.origin + point(px(0.0), bounds.size.height * y - px(1.0) * y);
        Bounds::new(origin, size(bounds.size.width, px(1.0)))
    };
    for y in [0.0, 0.5] {
        window.paint_quad(fill(line(y), palette.chart_grid));
    }
    window.paint_quad(fill(line(1.0), palette.field_line));
    if chart.points.is_empty() {
        return;
    }
    let runs = cached_paths(chart, bounds);
    for (area, stroke) in runs.iter() {
        if let Some(area) = area {
            window.paint_path(area.clone(), palette.chart_fill);
        }
        if let Some(stroke) = stroke {
            window.paint_path(stroke.clone(), palette.chart);
        }
    }
}

fn cached_paths(chart: &LineChart, bounds: Bounds<Pixels>) -> CachedRuns {
    let key = cache_key(chart, bounds);
    {
        let mut cache = PATH_CACHE.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(pos) = cache.iter().position(|(k, _)| *k == key) {
            let entry = cache.remove(pos);
            let runs = Arc::clone(&entry.1);
            cache.push(entry);
            return runs;
        }
    }
    let built: CachedRuns = Arc::from(build_paths(chart, bounds));
    let mut cache = PATH_CACHE.lock().unwrap_or_else(PoisonError::into_inner);
    if cache.len() >= PATH_CACHE_CAPACITY {
        cache.remove(0);
    }
    cache.push((key, Arc::clone(&built)));
    built
}

fn build_paths(chart: &LineChart, bounds: Bounds<Pixels>) -> Vec<(Option<Path>, Option<Path>)> {
    let bottom = bounds.bottom();
    let max_buckets = (f32::from(bounds.size.width).ceil() as usize).clamp(64, 1_200);
    let mut out = Vec::new();
    let mut reduced = Vec::new();
    for run in chart.points.chunk_by(|a, b| b.0 - a.0 <= chart.gap) {
        decimate_min_max(run, max_buckets, &mut reduced);
        let mut places: Vec<Point<Pixels>> =
            reduced.iter().map(|&at| place(chart, at, bounds)).collect();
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
        out.push((area.build().ok(), line.build().ok()));
    }
    out
}

/// Reduces a dense run to at most `2 * max_buckets + 2` points by emitting the min and max value
/// inside each bucket in chronological order so spikes and dips remain visually exact.
fn decimate_min_max(run: &[(i64, f64)], max_buckets: usize, out: &mut Vec<(i64, f64)>) {
    out.clear();
    if run.len() <= max_buckets.saturating_mul(2).saturating_add(2) {
        out.extend_from_slice(run);
        return;
    }
    let last = run.len() - 1;
    out.push(run[0]);
    let interior = &run[1..last];
    let step = interior.len() as f64 / max_buckets as f64;
    for bucket in 0..max_buckets {
        let start = (bucket as f64 * step) as usize;
        let end = (((bucket + 1) as f64 * step) as usize)
            .max(start + 1)
            .min(interior.len());
        if start >= end {
            continue;
        }
        let slice = &interior[start..end];
        let (mut min_i, mut max_i) = (0, 0);
        let (mut min_v, mut max_v) = (slice[0].1, slice[0].1);
        for (i, &(_, v)) in slice.iter().enumerate().skip(1) {
            if v < min_v {
                min_v = v;
                min_i = i;
            }
            if v > max_v {
                max_v = v;
                max_i = i;
            }
        }
        if min_i == max_i {
            out.push(slice[min_i]);
        } else if min_i < max_i {
            out.push(slice[min_i]);
            out.push(slice[max_i]);
        } else {
            out.push(slice[max_i]);
            out.push(slice[min_i]);
        }
    }
    out.push(run[last]);
}

fn cache_key(chart: &LineChart, bounds: Bounds<Pixels>) -> PathCacheKey {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for &(t, v) in &chart.points {
        hash ^= t as u64;
        hash = hash.wrapping_mul(0x0100_0000_01b3);
        hash ^= v.to_bits();
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    PathCacheKey {
        points_hash: hash,
        points_len: chart.points.len(),
        from: chart.from,
        to: chart.to,
        top_bits: chart.top.to_bits(),
        gap: chart.gap,
        origin_x: f32::from(bounds.origin.x).to_bits(),
        origin_y: f32::from(bounds.origin.y).to_bits(),
        width: f32::from(bounds.size.width).to_bits(),
        height: f32::from(bounds.size.height).to_bits(),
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

    /// Risk: min-max decimation drops a spike, reorders timestamps, or exceeds its vertex cap.
    #[test]
    fn min_max_decimation_preserves_endpoints_order_and_extremes() {
        let mut pts: Vec<(i64, f64)> = (0..1_440).map(|i| (i * 60, 20.0)).collect();
        pts[512] = (512 * 60, 99.5);
        pts[515] = (515 * 60, 1.25);
        let mut out = Vec::new();
        decimate_min_max(&pts, 120, &mut out);
        assert!(out.len() <= 242);
        assert_eq!(out.first(), pts.first());
        assert_eq!(out.last(), pts.last());
        assert!(out.windows(2).all(|w| w[0].0 < w[1].0));
        assert!(out.iter().any(|&(_, v)| (v - 99.5).abs() < f64::EPSILON));
        assert!(out.iter().any(|&(_, v)| (v - 1.25).abs() < f64::EPSILON));
    }
}
