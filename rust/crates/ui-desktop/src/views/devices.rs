//! Devices: the list, problems first.

pub(super) mod details;

use gpui::{Context, Div, IntoElement, ParentElement, StatefulInteractiveElement, Styled, div, px};
use labtether_ui_kit::{Tone, empty_state, primary_button, segment, segments};
use labtether_ui_state::{DeviceStatus, ListFilter, NodeRecord};

use super::alerts::alert_text;
use super::device_rows::{Columns, device_row};
use super::frame::PANEL_WIDTH;
use super::long_list::{Row, equal_rows};
use super::measured::{breach_tone, breach_words};
use super::parts::{device_state, device_tone, no_rows, on_click};
use super::{PageView, Ui, device_view};
use crate::DesktopShell;

pub(super) fn render(ui: &Ui, cx: &Context<DesktopShell>) -> PageView {
    let state = ui.state;
    if let Some((view, node)) = state.open_view() {
        return device_view::render(ui, view, node, cx);
    }
    let chosen = state.selected_asset_id.as_deref();
    let empty = || {
        if state.nodes.is_empty() {
            empty_state("No devices yet", "")
        } else if state.nodes.filter().query.trim().is_empty() {
            empty_state("No device needs attention", "")
        } else {
            empty_state("No matches", "")
        }
    };
    let row: Row = |ui, index, cx| {
        let (place, node) = ui.state.device_at(index)?;
        let selected = ui.state.selected_asset_id.as_ref() == Some(&node.asset_id);
        let row = device_row(ui, "device", node, place, columns(ui), selected, cx);
        Some(row.into_any_element())
    };
    let page = match state.nodes.shown_count() {
        0 => PageView::new(no_rows(ui, empty, cx)),
        count => equal_rows("devices", count, columns(ui).headings(), row, cx),
    };
    let page = if state.has_synced() && state.can("credentials:write") {
        page.action(
            primary_button("add-device", "Add device")
                .on_click(on_click(cx, |shell, window, cx| {
                    shell.add_device(window, cx)
                })),
        )
    } else {
        page
    };
    page.toolbar(toolbar(ui, cx)).panel(
        chosen.unwrap_or_default().to_owned(),
        state
            .selected_node()
            .map(|node| details::panel(ui, node, cx)),
    )
}

/// What fits beside the details of a device, or without them.
fn columns(ui: &Ui) -> Columns {
    let panel = match ui.state.selected_node() {
        Some(_) => PANEL_WIDTH,
        None => 0.0,
    };
    Columns::for_width(ui.page_width - panel)
}

fn toolbar(ui: &Ui, cx: &Context<DesktopShell>) -> Div {
    let choice = |id: &'static str, label: &'static str, filter: ListFilter| {
        segment(id, label, ui.state.nodes.filter().list == filter).on_click(on_click(
            cx,
            move |shell, _, cx| {
                shell.state.filter_devices(filter);
                cx.notify();
            },
        ))
    };
    div()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap(px(12.0))
        .child(div().w(px(360.0)).child(ui.inputs.devices_filter.clone()))
        .child(
            segments()
                .child(choice("devices-filter-all", "All", ListFilter::All))
                .child(choice(
                    "devices-filter-attention",
                    "Needs attention",
                    ListFilter::Narrow,
                )),
        )
}

/// The state of a device, or that of the worst alert rule it breaks.
pub(super) fn node_tone(node: &NodeRecord) -> Tone {
    let tone = device_tone(DeviceStatus::parse(&node.status));
    let breaches = || node.breaches.iter().map(breach_tone);
    match tone {
        Tone::Bad => Tone::Bad,
        _ if breaches().any(|tone| tone == Tone::Bad) => Tone::Bad,
        _ if !node.breaches.is_empty() => Tone::Warn,
        tone => tone,
    }
}

/// Why a device needs a person: its alert or the alert rules it breaks, else its state.
pub(super) fn device_words(ui: &Ui, node: &NodeRecord) -> String {
    let status = DeviceStatus::parse(&node.status);
    let mut words: Vec<String> = Vec::new();
    match ui.state.open_alert_of(&node.asset_id) {
        Some(alert) if status == DeviceStatus::Degraded && alert.kind != "rule" => {
            words.push(alert_text(alert))
        }
        _ if status == DeviceStatus::Online && !node.breaches.is_empty() => {}
        _ => words.push(device_state(ui.clock, node)),
    }
    words.extend(node.breaches.iter().map(|breach| breach_words(ui, breach)));
    words.join(", ")
}
