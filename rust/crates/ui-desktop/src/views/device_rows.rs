//! The row of a device: its picture, its name with what it is or what is wrong with it, and how
//! busy and full it is. A guest hangs on a line below its host.

use gpui::{
    Context, Div, ParentElement, SharedString, Stateful, StatefulInteractiveElement, Styled, div,
    prelude::FluentBuilder, px,
};
use labtether_ui_kit::{
    Icon, Rgb, Tint, Tone, clickable, icon_tile, meter, solid, tall_row, theme, two_lines,
};
use labtether_ui_state::{DeviceKind, DeviceStatus, NodeRecord, TreeRow, platform_label};

use super::Ui;
use super::connected_devices::type_words;
use super::device_lists::{self, Column};
use super::devices::{device_words, node_tone};
use super::measured::{Measure, breach_tone, latest};
use super::parts::{DOT, on_click, row_end};
use crate::DesktopShell;

const TILE: f32 = 32.0;
const GUEST_TILE: f32 = 28.0;
/// From the edge of a row to its tile.
const EDGE: f32 = 11.0;
/// How much further in a guest stands than its host.
const STEP: f32 = 36.0;
const ROW: f32 = 48.0;

/// How much of a device's measurements fits into its row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Columns {
    None,
    Numbers,
    /// A bar with the number after it.
    Meters,
}

impl Columns {
    pub const fn for_width(width: f32) -> Self {
        if width >= 740.0 {
            Self::Meters
        } else if width >= 560.0 {
            Self::Numbers
        } else {
            Self::None
        }
    }

    const fn width(self) -> f32 {
        match self {
            Self::None => 0.0,
            Self::Numbers => 64.0,
            Self::Meters => 130.0,
        }
    }

    /// The heading of one of them.
    pub const fn column(self, label: &'static str) -> Column {
        match self {
            Self::Meters => Column::Text(label, self.width()),
            _ => Column::Number(label, self.width()),
        }
    }

    /// The line above the rows.
    pub fn headings(self) -> Option<Div> {
        let column = |measure: Measure| self.column(measure.label());
        (self != Self::None).then(|| {
            device_lists::headings("Name", &Measure::MAIN.map(column), 0.0)
                .pl(px(EDGE + 1.0 + TILE + 12.0))
        })
    }

    /// How full something is.
    pub fn share(self, percent: f64) -> Div {
        self.cell(Some(percent), format!("{percent:.0}%"), Tone::Neutral)
    }

    fn cell(self, percent: Option<f64>, words: String, tone: Tone) -> Div {
        let cell = div()
            .flex()
            .flex_none()
            .flex_row()
            .items_center()
            .gap(px(10.0))
            .w(px(self.width()));
        let has_words = !words.is_empty();
        let number = row_end(words).text_color(solid(match tone {
            Tone::Warn | Tone::Bad => tone.word(),
            _ if percent.is_some() => theme().text2,
            _ => theme().text3,
        }));
        match percent.filter(|_| self == Self::Meters && has_words) {
            Some(percent) => cell
                .child(meter(percent, tone).flex_1())
                .child(number.w(px(40.0)).text_left()),
            None if self == Self::Meters => cell.child(number),
            None => cell.justify_end().child(number),
        }
    }
}

pub(super) fn device_icon(node: &NodeRecord) -> Icon {
    match DeviceKind::of(node) {
        DeviceKind::Server => Icon::Devices,
        DeviceKind::Storage => Icon::Storage,
        DeviceKind::Computer => Icon::RemoteView,
        DeviceKind::Laptop => Icon::Laptop,
        DeviceKind::Board => Icon::Board,
        DeviceKind::Vm => Icon::Vm,
        DeviceKind::Container => Icon::Containers,
        DeviceKind::Router => Icon::Router,
        DeviceKind::Switch => Icon::Switch,
    }
}

/// The colour of the lines between devices.
pub(super) fn line_color() -> Rgb {
    Tint::new(theme().text3, 0.45).over(theme().surface)
}

/// `list` keeps the ids of two lists apart. `place` draws the lines to the host and the guests.
pub(super) fn device_row(
    ui: &Ui,
    list: &str,
    node: &NodeRecord,
    place: Option<&TreeRow>,
    columns: Columns,
    selected: bool,
    cx: &Context<DesktopShell>,
) -> Stateful<Div> {
    let tone = node_tone(node);
    let needs_person = matches!(tone, Tone::Warn | Tone::Bad);
    let depth = place.map_or(0, |place| place.depth);
    let size = if depth > 0 { GUEST_TILE } else { TILE };
    let name = ui.state.device_name(&node.asset_id).to_owned();
    let about = if needs_person {
        device_words(ui, node)
    } else {
        what_it_is(node, place)
    };
    let detail = problem_words(tone).truncate().child(about.clone());
    let asset_id = node.asset_id.clone();
    clickable(tall_row(format!("{list}-row-{asset_id}")), selected)
        .aria_label(format!("{name}, {about}"))
        .relative()
        .h(px(ROW))
        .pl(px(EDGE + STEP * depth as f32))
        .children(place.map(lines).unwrap_or_default())
        .child(icon_tile(device_icon(node), size, tone))
        .child(two_lines(SharedString::from(name), detail))
        .when(columns != Columns::None, |row| {
            row.children(Measure::MAIN.map(|measure| value_cell(node, measure, columns)))
        })
        .on_click(on_click(cx, move |shell, _, cx| {
            shell.open_device(&asset_id, cx);
        }))
}

/// A device to choose, on a page that opens something on it.
pub(super) fn device_choice(
    ui: &Ui,
    id: String,
    node: &NodeRecord,
    detail: String,
    selected: bool,
) -> Stateful<Div> {
    let name = ui.state.device_name(&node.asset_id).to_owned();
    clickable(tall_row(id), selected)
        .aria_label(format!("{name}, {detail}"))
        .child(icon_tile(device_icon(node), TILE, Tone::Neutral))
        .child(two_lines(SharedString::from(name), detail))
}

/// The second line of a row, in the colour of the problem that it names.
pub(super) fn problem_words(tone: Tone) -> Div {
    div().when(matches!(tone, Tone::Warn | Tone::Bad), |words| {
        words.text_color(solid(tone.word()))
    })
}

/// "Linux · VM", "Proxmox · 3 guests", with a state that is neither good nor bad.
pub(super) fn what_it_is(node: &NodeRecord, place: Option<&TreeRow>) -> String {
    let status = DeviceStatus::parse(&node.status);
    let kind = type_words(node).or_else(|| DeviceKind::of(node).guest_word());
    let guests = match place.map_or(0, |place| place.guests) {
        0 => None,
        1 => Some("1 guest".to_owned()),
        count => Some(format!("{count} guests")),
    };
    let state = match status {
        DeviceStatus::Unknown | DeviceStatus::Stopped => Some(status.label().to_owned()),
        _ => None,
    };
    [
        Some(platform_label(&node.platform)),
        kind.map(str::to_owned),
        guests,
        state,
    ]
    .into_iter()
    .flatten()
    .filter(|word| !word.is_empty())
    .collect::<Vec<_>>()
    .join(DOT)
}

/// From the tile of the host down to this row, past it to the next guest, and from this tile to
/// its own guests.
fn lines(place: &TreeRow) -> Vec<Div> {
    let center = |depth: usize| {
        let size = if depth > 0 { GUEST_TILE } else { TILE };
        EDGE + STEP * depth as f32 + size / 2.0
    };
    let down = |depth: usize, from: f32, to: f32| {
        div()
            .absolute()
            .left(px(center(depth)))
            .top(px(from))
            .w(px(1.0))
            .h(px(to - from))
            .bg(solid(line_color()))
    };
    let middle = ROW / 2.0 - 1.0;
    // The border of the row lies above and below it.
    let (top, bottom) = (-1.0, ROW - 1.0);
    let mut lines: Vec<Div> = (0..place.depth.saturating_sub(1).min(32))
        .filter(|rail| place.rails & (1 << rail) != 0)
        .map(|rail| down(rail, top, bottom))
        .collect();
    if let Some(host) = place.depth.checked_sub(1) {
        let from = center(host);
        let to = EDGE + STEP * place.depth as f32 - 4.0;
        lines.push(
            div()
                .absolute()
                .left(px(from))
                .top(px(top))
                .w(px(to - from))
                .h(px(middle - top))
                .border_l_1()
                .border_b_1()
                .rounded_bl(px(6.0))
                .border_color(solid(line_color())),
        );
        if !place.is_last {
            lines.push(down(host, middle - 8.0, bottom));
        }
    }
    if place.guests > 0 {
        let size = if place.depth > 0 { GUEST_TILE } else { TILE };
        lines.push(down(place.depth, middle + size / 2.0 + 1.0, bottom));
    }
    lines
}

/// A bar with the latest value after it, for the details of a device.
pub(super) fn value_line(node: &NodeRecord, measure: Measure) -> Option<Div> {
    let words = latest(node, measure)?;
    let value = node
        .metrics
        .as_ref()
        .and_then(|metrics| measure.value(metrics));
    let tone = measure.breach(node).map_or(Tone::Neutral, breach_tone);
    let line = div().flex().flex_row().items_center().gap(px(10.0));
    Some(match value {
        Some(percent) => {
            let number = div().flex_none().w(px(40.0)).text_right().child(words);
            let color = match tone {
                Tone::Warn | Tone::Bad => tone.word(),
                _ => theme().text,
            };
            line.child(meter(percent, tone).flex_1())
                .child(number.text_color(solid(color)))
        }
        None => line.child(words),
    })
}

/// The latest value, in the colour of the alert rule it breaks.
fn value_cell(node: &NodeRecord, measure: Measure, columns: Columns) -> Div {
    let value = node
        .metrics
        .as_ref()
        .and_then(|metrics| measure.value(metrics));
    let words = match latest(node, measure) {
        // Once is enough for a device that sends nothing.
        Some(_) if node.metrics.is_none() && measure != Measure::Cpu => String::new(),
        words => words.unwrap_or_default(),
    };
    let tone = measure.breach(node).map_or(Tone::Neutral, breach_tone);
    columns.cell(value, words, tone)
}
