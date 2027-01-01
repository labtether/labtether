//! Dashboard: what needs a person, what runs now, the devices, the services and the map.

use gpui::{
    Context, Div, IntoElement, ParentElement, SharedString, StatefulInteractiveElement, Styled,
    div, px,
};
use labtether_ui_kit::{
    TextStyles, clickable, dialog, empty_state, list_row, note, primary_button, quiet_link,
    section, section_title, sheet,
};
use labtether_ui_state::{DeviceStatus, Page, RunStatus};

use super::alerts::alert_row;
use super::device_rows::{Columns, device_row};
use super::map_layout::first_row;
use super::parts::{no_rows, on_click, one_line, row_end};
use super::services::launcher;
use super::{PageView, Ui, connect_form, fleet_map};
use crate::DesktopShell;

/// Longer lists end in a link to their page.
const MAX_PROBLEMS: usize = 6;
const MAX_DEVICES: usize = 8;
const MAX_SERVICES: usize = 18;
const MAX_GUESTS: usize = 6;
/// Two blocks fit beside each other from here on.
const TWO_BLOCKS: f32 = 760.0;

pub(super) fn render(ui: &Ui, cx: &Context<DesktopShell>) -> PageView {
    if !ui.state.has_hub() && !ui.state.starting {
        return PageView::new(first_run(ui, cx));
    }
    if !ui.state.has_synced() {
        return PageView::new(no_rows(ui, || note(""), cx));
    }
    if ui.state.nodes.is_empty() && ui.state.open_alerts().next().is_none() {
        return PageView::new(no_devices(ui, cx));
    }
    PageView::new(
        div()
            .flex()
            .flex_col()
            .flex_none()
            .gap(px(28.0))
            .child(now(ui, cx))
            .child(devices(ui, cx))
            .children(services(ui, cx))
            .children(topology(ui, cx)),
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

/// A new Hub has one thing to do, so that stands here alone.
fn no_devices(ui: &Ui, cx: &Context<DesktopShell>) -> Div {
    let add = ui.state.can("credentials:write").then(|| {
        primary_button("add-device", "Add device").on_click(on_click(cx, |shell, window, cx| {
            shell.add_device(window, cx)
        }))
    });
    sheet().child(empty_state("No devices yet", "").children(add))
}

/// What needs a person, and beside it what runs, while something does.
fn now(ui: &Ui, cx: &Context<DesktopShell>) -> Div {
    let attention = needs_attention(ui, cx);
    let Some(running) = running(ui, cx) else {
        return attention;
    };
    let blocks = div().flex().flex_none();
    if ui.page_width < TWO_BLOCKS {
        return blocks
            .flex_col()
            .gap(px(28.0))
            .child(attention)
            .child(running);
    }
    blocks
        .flex_row()
        .items_start()
        .gap(px(24.0))
        .child(attention.flex_1().min_w(px(0.0)))
        .child(running.w(px(340.0)))
}

/// Saved actions and schedules that the Hub runs now.
fn running(ui: &Ui, cx: &Context<DesktopShell>) -> Option<Div> {
    let is_running = |status| matches!(status, Some(RunStatus::Queued | RunStatus::Running));
    let automation = &ui.state.automation;
    let row = |id: &str, name: &str, status: Option<RunStatus>, at: Option<i64>, page: Page| {
        // The heading already says that it runs.
        let words = match (status, at.filter(|&at| at > 0)) {
            (Some(RunStatus::Running), Some(at)) => format!("Since {}", ui.clock.short(at)),
            (status, _) => status.map(RunStatus::label).unwrap_or_default().to_owned(),
        };
        clickable(list_row(format!("running-{id}")), false)
            .child(one_line(SharedString::from(name.to_owned()), ""))
            .child(row_end(words))
            .on_click(on_click(cx, move |shell, _, cx| {
                shell.select_page(page, cx)
            }))
            .into_any_element()
    };
    let actions = automation
        .actions
        .iter()
        .filter(|action| is_running(action.last_run_status))
        .map(|action| {
            row(
                &action.id,
                &action.name,
                action.last_run_status,
                action.last_run_unix,
                Page::Actions,
            )
        });
    let schedules = automation
        .schedules
        .iter()
        .filter(|schedule| is_running(schedule.last_run_status))
        .map(|schedule| {
            let status = schedule.last_run_status;
            let at = schedule.last_run_unix;
            row(&schedule.id, &schedule.name, status, at, Page::Schedules)
        });
    let rows: Vec<_> = actions.chain(schedules).take(MAX_PROBLEMS).collect();
    (!rows.is_empty()).then(|| section(section_title("Running"), sheet().children(rows)))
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
        .chain(silent.chain(busy).map(|node| {
            device_row(ui, "attention", node, None, Columns::None, false, cx).into_any_element()
        }))
        .take(MAX_PROBLEMS)
        .collect();
    let all = all_of("alerts", state.open_alerts().count(), MAX_PROBLEMS);
    let sheet = if rows.is_empty() {
        sheet().child(note("No open alerts"))
    } else {
        sheet().children(rows)
    };
    section(
        section_title("Needs attention").child(page_link("all-alerts", all, Page::Alerts, cx)),
        sheet,
    )
}

fn devices(ui: &Ui, cx: &Context<DesktopShell>) -> Div {
    let columns = Columns::for_width(ui.page_width);
    let rows: Vec<_> = ui
        .state
        .nodes
        .iter()
        .skip_while(|node| DeviceStatus::parse(&node.status).is_problem())
        .filter(|node| node.breaches.is_empty())
        .take(MAX_DEVICES)
        .map(|node| device_row(ui, "dashboard", node, None, columns, false, cx).into_any_element())
        .collect();
    let nothing = if ui.state.nodes.iter().any(|node| !node.breaches.is_empty()) {
        "No other device is online"
    } else {
        "No device is online"
    };
    let all = all_of("devices", ui.state.nodes.len(), MAX_DEVICES);
    let sheet = if rows.is_empty() {
        sheet().child(note(nothing))
    } else {
        sheet().children(columns.headings()).children(rows)
    };
    section(
        section_title("Devices").child(page_link("all-devices", all, Page::Devices, cx)),
        sheet,
    )
}

/// Opens an app with one click. Nothing while the Hub lists none.
fn services(ui: &Ui, cx: &Context<DesktopShell>) -> Option<Div> {
    let services = &ui.state.infra.services;
    if services.is_empty() {
        return None;
    }
    let columns = (ui.page_width / 190.0).floor().clamp(2.0, 6.0);
    let width = (ui.page_width - 10.0) / columns;
    let cells = services
        .iter()
        .take(MAX_SERVICES)
        .map(|service| launcher(service, cx).w(px(width)));
    let all = all_of("services", services.len(), MAX_SERVICES);
    let link = page_link("all-services", all, Page::Services, cx);
    Some(section(
        section_title("Services").child(link),
        sheet().flex_row().flex_wrap().children(cells),
    ))
}

/// The first hosts of the map. Without guests and links it would say nothing new.
fn topology(ui: &Ui, cx: &Context<DesktopShell>) -> Option<Div> {
    let map = ui.state.infra.map();
    if map.links.is_empty() && map.clusters.iter().all(|cluster| cluster.guests == 0) {
        return None;
    }
    let width = ui.page_width - 10.0;
    let first = first_row(map, width, MAX_GUESTS);
    let link = page_link("open-topology", "Open topology", Page::Topology, cx);
    Some(section(
        section_title("Topology").child(link),
        sheet().child(fleet_map::draw(ui, &first, width, None, cx)),
    ))
}

/// The words of the link to the whole list. They say how long it is when this page cuts it short.
fn all_of(things: &str, count: usize, shown: usize) -> String {
    if count > shown {
        format!("All {count} {things}")
    } else {
        format!("All {things}")
    }
}

fn page_link(
    id: &'static str,
    label: impl Into<SharedString>,
    page: Page,
    cx: &Context<DesktopShell>,
) -> impl IntoElement {
    div().flex_none().text_meta().child(
        quiet_link(id, label).on_click(on_click(cx, move |shell, _, cx| {
            shell.select_page(page, cx)
        })),
    )
}
