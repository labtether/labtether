//! Draws the map: hosts as tiles with their guests below them, and the links between them.

use std::ops::Range;

use gpui::{
    AnyElement, Bounds, Context, Div, FontWeight, Hsla, InteractiveElement, IntoElement,
    ParentElement, PathBuilder, Pixels, Point, Role, SharedString, StatefulInteractiveElement,
    Styled, Window, canvas, div, point, prelude::FluentBuilder, px, transparent_black,
};
use labtether_ui_kit::{TextStyles, Tone, focus_ring, icon, open_tile, solid, theme};
use labtether_ui_state::{DeviceStatus, FleetMap, MapLink, NodeRecord, Page, TreeRow};

use super::Ui;
use super::device_rows::{device_icon, line_color};
use super::map_layout::{GUEST, HEAD, MapLayout, Place, TILE};
use super::parts::{device_state, device_tone, on_click};
use crate::DesktopShell;

const CORNER: f32 = 7.0;
/// How high the word about a problem is. Without one the lines to the guests start higher.
const STATUS_WORD: f32 = 14.0;
/// How much further in a guest of a guest stands.
const STEP: f32 = 18.0;
/// In a larger fleet only the links of the chosen device are drawn, or nobody could follow one.
const MAX_LINKS: usize = 120;
/// Devices just outside the view are drawn ahead.
const AHEAD: f32 = 200.0;

/// The map at `width`. Only what touches `view` is built, so that it stays quick for any fleet.
pub(super) fn draw(
    ui: &Ui,
    map: &FleetMap,
    width: f32,
    view: Option<Range<f32>>,
    cx: &Context<DesktopShell>,
) -> Div {
    let layout = MapLayout::new(&map.clusters, width);
    let tree = ui.state.infra.tree();
    let chosen = ui.state.infra.selected_topology_node_id.as_deref();
    let chosen = |node: &NodeRecord| chosen == Some(&*node.asset_id);
    let in_view = |place: &Place| {
        view.as_ref().is_none_or(|view| {
            place.top < view.end + AHEAD && place.top + place.height > view.start - AHEAD
        })
    };
    let mut devices: Vec<AnyElement> = Vec::new();
    let mut lines: Vec<Line> = Vec::new();
    for (cluster, place) in map.clusters.iter().zip(&layout.places) {
        if !in_view(place) {
            continue;
        }
        let Some(rows) = tree.get(cluster.row..=cluster.row + cluster.guests) else {
            continue;
        };
        let Some((host, guests)) = rows.split_first() else {
            continue;
        };
        let mut below_host = place.top + HEAD;
        if let Some(node) = ui.state.nodes.get(host.node) {
            devices.push(host_tile(ui, node, place, chosen(node), cx));
            if !DeviceStatus::parse(&node.status).is_problem() {
                below_host -= STATUS_WORD;
            }
        }
        lines.extend(guest_lines(guests, place, below_host));
        for (index, row) in guests.iter().enumerate() {
            if let Some(node) = ui.state.nodes.get(row.node) {
                let top = place.top + HEAD + GUEST * index as f32;
                devices.push(guest(ui, node, row, place, top, chosen(node), cx));
            }
        }
    }
    let is_chosen = |link: &MapLink| {
        link.nodes
            .iter()
            .filter_map(|&node| ui.state.nodes.get(node))
            .any(chosen)
    };
    let drawn: Vec<MapLink> = map
        .links
        .iter()
        .filter(|link| map.links.len() <= MAX_LINKS || is_chosen(link))
        .take(MAX_LINKS)
        .copied()
        .collect();
    lines.extend(
        layout
            .routes(&drawn)
            .into_iter()
            .zip(&drawn)
            .map(|(corners, link)| Line {
                corners,
                is_chosen: is_chosen(link),
            }),
    );
    // The links of the chosen device lie on top.
    lines.sort_by_key(|line| line.is_chosen);
    let drawing = canvas(
        |_, _, _| {},
        move |bounds, (), window, _| paint(&lines, bounds, window),
    );
    div()
        .relative()
        .flex_none()
        .w(px(width))
        .h(px(layout.height))
        .child(drawing.absolute().size_full())
        .children(devices)
}

struct Line {
    corners: Vec<(f32, f32)>,
    is_chosen: bool,
}

fn paint(lines: &[Line], bounds: Bounds<Pixels>, window: &mut Window) {
    for line in lines {
        let (color, width): (Hsla, f32) = match line.is_chosen {
            true => (solid(theme().text2), 1.5),
            false => (solid(line_color()), 1.0),
        };
        let corners: Vec<_> = line
            .corners
            .iter()
            .map(|&(x, y)| bounds.origin + point(px(x), px(y)))
            .collect();
        if let Ok(path) = rounded(&corners, width).build() {
            window.paint_path(path, color);
        }
    }
}

/// A line through `corners` that turns softly.
fn rounded(corners: &[Point<Pixels>], width: f32) -> PathBuilder {
    let mut path = PathBuilder::stroke(px(width));
    let Some((&first, rest)) = corners.split_first() else {
        return path;
    };
    path.move_to(first);
    let toward = |from: Point<Pixels>, to: Point<Pixels>| {
        let (x, y) = (f32::from(to.x - from.x), f32::from(to.y - from.y));
        let length = x.hypot(y);
        let part = CORNER.min(length / 2.0) / length.max(f32::EPSILON);
        from + point(px(x * part), px(y * part))
    };
    let mut before = first;
    for pair in rest.windows(2) {
        let (corner, next) = (pair[0], pair[1]);
        path.line_to(toward(corner, before));
        path.curve_to(toward(corner, next), corner);
        before = corner;
    }
    if let Some(&last) = rest.last() {
        path.line_to(last);
    }
    path
}

/// From `below_host`, or from the guest it runs on, to every guest.
fn guest_lines(guests: &[TreeRow], place: &Place, below_host: f32) -> Vec<Line> {
    let middle = |index: usize| place.top + HEAD + GUEST * (index as f32 + 0.5);
    let mut lines = Vec::with_capacity(guests.len());
    let mut starts = vec![below_host];
    for (index, row) in guests.iter().enumerate() {
        let depth = row.depth.saturating_sub(1);
        starts.truncate(depth + 1);
        let x = place.center() + STEP * depth as f32;
        let from = starts.last().copied().unwrap_or(below_host);
        lines.push(Line {
            corners: vec![
                (x, from),
                (x, middle(index)),
                (x + STEP - 6.0, middle(index)),
            ],
            is_chosen: false,
        });
        // The line to the next one goes on where this one turns.
        if let Some(start) = starts.last_mut() {
            *start = middle(index) - CORNER;
        }
        starts.push(middle(index) + 9.0);
    }
    lines
}

fn host_tile(
    ui: &Ui,
    node: &NodeRecord,
    place: &Place,
    chosen: bool,
    cx: &Context<DesktopShell>,
) -> AnyElement {
    let status = DeviceStatus::parse(&node.status);
    let tone = device_tone(status);
    let width = 2.0 * (place.center() - place.left);
    device(ui, node, cx)
        .left(px(place.left))
        .top(px(place.top))
        .w(px(width))
        .flex_col()
        .items_center()
        .child(open_tile(device_icon(node), TILE, tone, chosen))
        .child(
            div()
                .mt(px(6.0))
                .max_w_full()
                .px(px(4.0))
                .text_meta()
                .font_weight(FontWeight::MEDIUM)
                .text_color(solid(theme().text))
                .truncate()
                .child(name_of(ui, node)),
        )
        .when(status.is_problem(), |tile| {
            tile.child(
                div()
                    .max_w_full()
                    .px(px(2.0))
                    .text_micro()
                    .text_color(solid(tone.word()))
                    .truncate()
                    .child(status.label()),
            )
        })
        .into_any_element()
}

fn guest(
    ui: &Ui,
    node: &NodeRecord,
    row: &TreeRow,
    place: &Place,
    top: f32,
    chosen: bool,
    cx: &Context<DesktopShell>,
) -> AnyElement {
    let tone = device_tone(DeviceStatus::parse(&node.status));
    let is_problem = matches!(tone, Tone::Warn | Tone::Bad);
    let left = place.center() + STEP * row.depth as f32 - 4.0;
    let text = match tone {
        _ if is_problem => tone.word(),
        _ if chosen => theme().text,
        _ => theme().text2,
    };
    device(ui, node, cx)
        .left(px(left))
        .top(px(top + 1.0))
        .h(px(GUEST - 2.0))
        .max_w(px(place.left + place.width - left - 4.0))
        .flex_row()
        .items_center()
        .gap(px(7.0))
        .px(px(5.0))
        .when(chosen, |item| item.bg(solid(theme().selected)))
        .when(!chosen, |item| {
            item.hover(|style| style.bg(solid(theme().hover)))
        })
        .child(icon(device_icon(node), 16.0, solid(text)))
        .child(
            div()
                .min_w(px(0.0))
                .text_meta()
                .text_color(solid(text))
                .truncate()
                .child(name_of(ui, node)),
        )
        .when(is_problem, |item| {
            item.child(labtether_ui_kit::status_dot(tone).size(px(7.0)))
        })
        .into_any_element()
}

/// Anything on the map that opens its device beside it.
fn device(ui: &Ui, node: &NodeRecord, cx: &Context<DesktopShell>) -> gpui::Stateful<Div> {
    let asset_id = node.asset_id.clone();
    let id = SharedString::from(format!("topology-node-{asset_id}"));
    let words = format!("{}, {}", name_of(ui, node), device_state(ui.clock, node));
    div()
        .id(id.clone())
        .debug_selector(move || id.to_string())
        .role(Role::Button)
        .aria_label(words)
        .tab_index(0)
        .absolute()
        .flex()
        .rounded(px(7.0))
        .border_1()
        .border_color(transparent_black())
        .cursor_pointer()
        .focus_visible(focus_ring)
        .on_click(on_click(cx, move |shell, _, cx| {
            shell.state.infra.selected_topology_node_id = Some(asset_id.clone());
            shell.select_page(Page::Topology, cx);
        }))
}

fn name_of(ui: &Ui, node: &NodeRecord) -> SharedString {
    SharedString::from(ui.state.device_name(&node.asset_id).to_owned())
}
