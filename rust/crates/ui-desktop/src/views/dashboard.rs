//! Dashboard: counts, what needs a person, and the devices.

use gpui::{
    Context, Div, IntoElement, ParentElement, SharedString, StatefulInteractiveElement, Styled,
    div, px,
};
use labtether_ui_kit::{
    TextStyles, Tone, clickable, dialog, link, list_row, note, section, section_title, sheet,
    stat_cell, stat_row,
};
use labtether_ui_state::{DeviceStatus, ListFilter, Page};

use super::alerts::alert_row;
use super::devices::{device_row, seen};
use super::parts::{device_tone, no_rows, on_click, one_line, row_dot, row_end};
use super::{PageView, Ui, connect_form};
use crate::DesktopShell;

/// Longer lists end in a link to their page.
const MAX_PROBLEMS: usize = 6;
const MAX_DEVICES: usize = 12;

pub(super) fn render(ui: &Ui, cx: &Context<DesktopShell>) -> PageView {
    if !ui.state.has_hub() && !ui.state.starting {
        return PageView::new(first_run(ui, cx));
    }
    if !ui.state.has_synced() {
        return PageView::new(no_rows(ui, || note(""), cx));
    }
    PageView::new(
        div()
            .flex()
            .flex_col()
            .flex_none()
            .gap(px(28.0))
            .child(counts(ui, cx))
            .child(needs_attention(ui, cx))
            .child(devices(ui, cx)),
    )
}

/// Asks for the Hub in the middle of the page, so a new install starts with one clear step.
fn first_run(ui: &Ui, cx: &Context<DesktopShell>) -> Div {
    div()
        .flex()
        .justify_center()
        .pt(px(72.0))
        .pb(px(24.0))
        .child(
            dialog("Connect to your Hub")
                .shadow_none()
                .child(connect_form::render(ui, false, cx)),
        )
}

fn counts(ui: &Ui, cx: &Context<DesktopShell>) -> Div {
    let counts = ui.state.fleet_counts();
    let cell = |id: &'static str, label: &'static str, count, tone, page, filter| {
        clickable(stat_cell(id, label, count, tone), false).on_click(on_click(
            cx,
            move |shell, _, cx| {
                shell.state.filter_devices(filter);
                shell.select_page(page, cx);
            },
        ))
    };
    let current = ui.state.nodes.filter().list;
    let (all, narrow) = (ListFilter::All, ListFilter::Narrow);
    let devices = Page::Devices;
    stat_row([
        cell(
            "stat-online",
            "Online",
            counts.online,
            Tone::Ok,
            devices,
            all,
        ),
        cell(
            "stat-degraded",
            "Degraded",
            counts.degraded,
            Tone::Warn,
            devices,
            narrow,
        ),
        cell(
            "stat-offline",
            "Offline",
            counts.offline,
            Tone::Bad,
            devices,
            narrow,
        ),
        cell(
            "stat-alerts",
            "Alerts",
            counts.active_alerts,
            Tone::Bad,
            Page::Alerts,
            current,
        ),
    ])
}

/// Open alerts, then devices with a problem that has no alert, then devices that break an alert
/// rule while their alert says something else.
fn needs_attention(ui: &Ui, cx: &Context<DesktopShell>) -> Div {
    let state = ui.state;
    // Problems stand first in the list of devices.
    let silent = state
        .nodes
        .iter()
        .take_while(|node| DeviceStatus::parse(&node.status).is_problem())
        .filter(|node| state.open_alert_of(&node.asset_id).is_none());
    let busy = state.nodes.iter().filter(|node| {
        !node.breaches.is_empty()
            && match state.open_alert_of(&node.asset_id) {
                Some(alert) => alert.kind != "rule",
                None => !DeviceStatus::parse(&node.status).is_problem(),
            }
    });
    let rows: Vec<_> = state
        .open_alerts()
        .map(|alert| {
            let asset_id = alert.asset_id.clone();
            clickable(
                alert_row(ui, &format!("attention-{asset_id}"), alert, None),
                false,
            )
            .on_click(on_click(cx, move |shell, _, cx| {
                shell.open_device(&asset_id, cx)
            }))
            .into_any_element()
        })
        .chain(
            silent
                .chain(busy)
                .map(|node| device_row(ui, "attention", node, false, cx).into_any_element()),
        )
        .take(MAX_PROBLEMS)
        .collect();
    let sheet = if rows.is_empty() {
        sheet().child(note("No open alerts"))
    } else {
        sheet().children(rows)
    };
    section(
        section_title("Needs attention").child(page_link(
            "all-alerts",
            "All alerts",
            Page::Alerts,
            cx,
        )),
        sheet,
    )
}

fn devices(ui: &Ui, cx: &Context<DesktopShell>) -> Div {
    let rows: Vec<_> = ui
        .state
        .nodes
        .iter()
        .skip_while(|node| DeviceStatus::parse(&node.status).is_problem())
        .filter(|node| node.breaches.is_empty())
        .take(MAX_DEVICES)
        .map(|node| {
            let asset_id = node.asset_id.clone();
            let status = DeviceStatus::parse(&node.status);
            clickable(list_row(format!("dashboard-device-{asset_id}")), false)
                .child(row_dot(device_tone(status)))
                .child(one_line(
                    SharedString::from(ui.state.device_name(&node.asset_id).to_owned()),
                    labtether_ui_state::platform_label(&node.platform),
                ))
                .child(row_end(seen(ui, node)))
                .on_click(on_click(cx, move |shell, _, cx| {
                    shell.open_device(&asset_id, cx)
                }))
                .into_any_element()
        })
        .collect();
    let nothing = if ui.state.nodes.is_empty() {
        "No devices yet"
    } else if ui.state.nodes.iter().any(|node| !node.breaches.is_empty()) {
        "No other device is online"
    } else {
        "No device is online"
    };
    let sheet = if rows.is_empty() {
        sheet().child(note(nothing))
    } else {
        sheet().children(rows)
    };
    section(
        section_title("Devices").child(page_link("all-devices", "All devices", Page::Devices, cx)),
        sheet,
    )
}

fn page_link(
    id: &'static str,
    label: &'static str,
    page: Page,
    cx: &Context<DesktopShell>,
) -> impl IntoElement {
    div().flex_none().text_meta().child(
        link(id, label).on_click(on_click(cx, move |shell, _, cx| {
            shell.select_page(page, cx)
        })),
    )
}
