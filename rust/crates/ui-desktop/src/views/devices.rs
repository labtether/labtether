//! Devices: the list, problems first, and the details of one device.

use gpui::{
    AnyElement, Context, Div, InteractiveElement, IntoElement, ParentElement, Stateful,
    StatefulInteractiveElement, Styled, div, prelude::FluentBuilder, px,
};
use labtether_ui_kit::{
    ButtonKind, TextStyles, Tone, chip, detail_panel, empty_state, key_value, link, primary_button,
    secondary_button, segment, segments, small,
};
use labtether_ui_state::{
    DeviceStatus, HubAction, ListFilter, NodeRecord, Page, PowerAction, Target, platform_label,
    title_case,
};

use super::alerts::alert_text;
use super::connected_devices::{guest_button, guest_items, is_connected, storage_of, type_words};
use super::device_rows::{Columns, device_row, value_line};
use super::frame::PANEL_WIDTH;
use super::long_list::{Row, equal_rows};
use super::measured::{Measure, breach_tone, breach_words};
use super::parts::{
    ActionMenu, close_panel, device_link, device_state, device_tone, health_tone, hub_button,
    link_list, moment, no_rows, on_click, row_dot, silence_item, silenced, state_word,
};
use super::{PageView, Ui, agent_updates, device_view, remote_view};
use crate::DesktopShell;
use crate::terminal::offers_terminal;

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
        state.selected_node().map(|node| details(ui, node, cx)),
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

fn details(ui: &Ui, node: &NodeRecord, cx: &Context<DesktopShell>) -> Div {
    let state = ui.state;
    let id = node.asset_id.as_str();
    let name = state.device_name(id).to_owned();
    let tone = node_tone(node);
    let target = Target::new(id, name.clone());
    let logs_of = target.clone();
    let terminal_on = target.clone();
    let has_terminal = offers_terminal(node) && state.can("terminal:write");
    let capabilities: Vec<_> = node
        .capabilities
        .iter()
        // Every device sends heartbeats. It is not a feature.
        .filter(|name| !name.eq_ignore_ascii_case("heartbeat") && !is_connected(node))
        // "process.stop" is a detail of another feature.
        .filter(|name| !name.contains('.'))
        .map(|name| match name.as_str() {
            "exec" => chip("Commands"),
            name => chip(title_case(&name.replace(['_', '-'], " "))),
        })
        .collect();
    detail_panel(name.clone(), close_panel(cx))
        .debug_selector(|| "device-detail".to_owned())
        .child(state_word(tone, device_words(ui, node)).whitespace_normal())
        .children(silenced(ui, id).map(|words| div().text_meta().child(words)))
        .child(
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap(px(8.0))
                .children(details_button(ui, node, cx))
                .when(has_terminal, |buttons| {
                    let button = small(secondary_button("device-terminal", "Terminal"));
                    buttons.child(button.on_click(on_click(cx, move |shell, window, cx| {
                        shell.open_terminal(terminal_on.clone(), window, cx)
                    })))
                })
                .children(super::files::open_button(ui, node, cx))
                .children(remote_view::button(ui, node, target.clone(), cx))
                .child(
                    small(secondary_button("device-logs", "Logs"))
                        .on_click(on_click(cx, move |shell, _, cx| {
                            shell.open_logs_of(logs_of.clone(), cx)
                        })),
                )
                .children(power_button(ui, node, target.clone(), cx))
                .child(div().flex_1())
                .children(device_menu(ui, node, target, cx)),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .child(key_value("Status", device_state(ui.clock, node)))
                .when(node.last_seen_unix > 0, |rows| {
                    rows.child(key_value("Last seen", moment(ui, node.last_seen_unix)))
                })
                .children(Measure::MAIN.into_iter().filter_map(|measure| {
                    Some(key_value(measure.label(), value_line(node, measure)?))
                }))
                .when(!node.platform.trim().is_empty(), |rows| {
                    rows.child(key_value("Platform", platform_label(&node.platform)))
                })
                .children(type_words(node).map(|words| key_value("Type", words)))
                .children(agent_updates::device_rows(ui, id, cx))
                .when(name != id && !is_connected(node), |rows| {
                    rows.child(key_value("ID", id.to_owned()))
                })
                .children(groups_of(ui, id, cx).map(|groups| key_value("Groups", groups)))
                .children(services_on(ui, id, cx).map(|services| key_value("Services", services)))
                .children(relations_of(ui, id, cx))
                .when(!capabilities.is_empty(), |rows| {
                    rows.child(key_value(
                        "Features",
                        div()
                            .flex()
                            .flex_row()
                            .flex_wrap()
                            .gap(px(6.0))
                            .children(capabilities),
                    ))
                }),
        )
        .children(storage_of(ui, id))
}

/// Opens the large view, for a person who may see what is in it.
fn details_button(ui: &Ui, node: &NodeRecord, cx: &Context<DesktopShell>) -> Option<Stateful<Div>> {
    let asset_id = node.asset_id.clone();
    (!ui.state.device_parts(node).is_empty()).then(|| {
        small(secondary_button("device-open", "Details"))
            .on_click(on_click(cx, move |shell, _, cx| {
                shell.open_device_view(&asset_id, cx)
            }))
    })
}

/// Only an agent that is connected and offers it can restart or shut down its device.
fn has_power(node: &NodeRecord) -> bool {
    node.connected && node.capabilities.iter().any(|name| name == "power")
}

/// Restart for a device that is there, Wake for one that is not.
fn power_button(
    ui: &Ui,
    node: &NodeRecord,
    target: Target,
    cx: &Context<DesktopShell>,
) -> Option<Stateful<Div>> {
    if let Some(action) = guest_button(node, &target) {
        return hub_button(ui, "guest-power", action, ButtonKind::Secondary, cx);
    }
    let (id, power) = if has_power(node) {
        ("device-restart", PowerAction::Restart)
    } else if DeviceStatus::parse(&node.status) == DeviceStatus::Offline && !is_connected(node) {
        ("device-wake", PowerAction::Wake)
    } else {
        return None;
    };
    let action = HubAction::Power(target, power);
    hub_button(ui, id, action, ButtonKind::Secondary, cx)
}

fn device_menu(
    ui: &Ui,
    node: &NodeRecord,
    target: Target,
    cx: &Context<DesktopShell>,
) -> Option<impl IntoElement> {
    let has_access = ui.state.admin.devices_with_access.contains(&target.id);
    let menu = ActionMenu::new(ui, "device-menu", &target.name, cx);
    guest_items(silence_item(menu, target.clone()), node, &target)
        .when(has_power(node), |menu| {
            menu.hub(HubAction::Power(target.clone(), PowerAction::ShutDown))
        })
        .when(has_access, |menu| {
            menu.hub(HubAction::RevokeDeviceAccess(target.clone()))
        })
        .build()
}

fn groups_of(ui: &Ui, id: &str, cx: &Context<DesktopShell>) -> Option<Div> {
    let links: Vec<AnyElement> = ui
        .state
        .infra
        .groups
        .iter()
        .filter(|group| group.member_ids.iter().any(|member| member == id))
        .map(|group| {
            let group_id = group.id.clone();
            link(format!("device-group-{group_id}"), group.name.clone())
                .on_click(on_click(cx, move |shell, _, cx| {
                    shell.state.infra.selected_group_id = Some(group_id.clone());
                    shell.select_page(Page::Groups, cx);
                }))
                .into_any_element()
        })
        .collect();
    (!links.is_empty()).then(|| link_list(links))
}

fn services_on(ui: &Ui, id: &str, cx: &Context<DesktopShell>) -> Option<Div> {
    let links: Vec<AnyElement> =
        ui.state
            .infra
            .services
            .iter()
            .filter(|service| service.host_id == id)
            .map(|service| {
                let service_id = service.id.clone();
                let name = link(format!("device-service-{service_id}"), service.name.clone())
                    .on_click(on_click(cx, move |shell, _, cx| {
                        shell.state.infra.selected_service_id = Some(service_id.clone());
                        shell.select_page(Page::Services, cx);
                    }));
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .when(service.status.is_problem(), |entry| {
                        entry.child(row_dot(health_tone(service.status)))
                    })
                    .child(name)
                    .into_any_element()
            })
            .collect();
    (!links.is_empty()).then(|| link_list(links))
}

/// "Runs on pve01", "Hosts docker01, media01": one line for each kind of link.
fn relations_of(ui: &Ui, id: &str, cx: &Context<DesktopShell>) -> Vec<Div> {
    let mut lines: Vec<(&'static str, Vec<AnyElement>)> = Vec::new();
    for link in ui.state.infra.topology.links_of(id) {
        let element = device_link(
            ui,
            format!("device-link-{}", link.other_id),
            link.other_id,
            "",
            cx,
        );
        match lines.iter_mut().find(|(word, _)| *word == link.word) {
            Some((_, links)) => links.push(element),
            None => lines.push((link.word, vec![element])),
        }
    }
    lines
        .into_iter()
        .map(|(word, links)| key_value(word, link_list(links)))
        .collect()
}
