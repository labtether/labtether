//! The details of one device: beside the list, and beside its charts.

use gpui::{
    AnyElement, Context, Div, InteractiveElement, IntoElement, ParentElement, Stateful,
    StatefulInteractiveElement, Styled, div, prelude::FluentBuilder, px,
};
use labtether_ui_kit::{
    ButtonKind, TextStyles, Tone, detail_panel, key_value, link, secondary_button, section,
    section_title, sheet, small,
};
use labtether_ui_state::{
    DeviceStatus, HubAction, NodeRecord, Page, PowerAction, Target, platform_label, title_case,
};

use super::{device_words, node_tone};
use crate::DesktopShell;
use crate::terminal::offers_terminal;
use crate::views::connected_devices::{
    guest_button, guest_items, is_connected, storage_of, type_words,
};
use crate::views::device_rows::value_line;
use crate::views::measured::Measure;
use crate::views::parts::{
    ActionMenu, close_panel, device_link, device_state, health_tone, hub_button, link_list, moment,
    on_click, row_dot, silence_item, silenced, state_word,
};
use crate::views::{Ui, agent_updates, files, remote_view};

/// The panel beside the list.
pub(super) fn panel(ui: &Ui, node: &NodeRecord, cx: &Context<DesktopShell>) -> Div {
    let id = node.asset_id.as_str();
    let name = ui.state.device_name(id).to_owned();
    let (tone, words) = (node_tone(node), device_words(ui, node));
    let status = device_state(ui.clock, node);
    let needs_person = matches!(tone, Tone::Warn | Tone::Bad);
    let target = Target::new(id, name.clone());
    let logs_of = target.clone();
    let menu = ActionMenu::new(ui, "device-menu", &target.name, cx);
    let menu = with_rare_items(ui, menu, node, &target);
    // The line below the name can say the status already.
    let status = (!needs_person || words != status).then(|| key_value("Status", status));
    detail_panel(name, close_panel(cx))
        .debug_selector(|| "device-detail".to_owned())
        .children(needs_person.then(|| state_word(tone, words).whitespace_normal()))
        .children(silenced(ui, id).map(|words| div().text_meta().child(words)))
        .child(
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap(px(8.0))
                .children(details_button(ui, node, cx))
                .children(open_buttons(ui, node, cx).map(small))
                .child(
                    small(secondary_button("device-logs", "Logs"))
                        .on_click(on_click(cx, move |shell, _, cx| {
                            shell.open_logs_of(logs_of.clone(), cx)
                        })),
                )
                .children(power_button(ui, node, &target, cx))
                .child(div().flex_1())
                .children(menu.build()),
        )
        .child(
            lines()
                .children(status)
                .when(node.last_seen_unix > 0, |rows| {
                    rows.child(key_value("Last seen", moment(ui, node.last_seen_unix)))
                })
                .children(Measure::MAIN.into_iter().filter_map(|measure| {
                    Some(key_value(measure.label(), value_line(node, measure)?))
                }))
                .children(facts(ui, node, cx))
                // The page of the device says the same with its tabs and buttons.
                .children(features(node).map(|features| key_value("Features", features))),
        )
        .children(storage_of(ui, id))
}

/// What the device is and what belongs to it, beside its charts.
pub(in crate::views) fn section_beside_charts(
    ui: &Ui,
    node: &NodeRecord,
    cx: &Context<DesktopShell>,
) -> Div {
    let silenced = silenced(ui, &node.asset_id);
    let sheet = sheet()
        .debug_selector(|| "device-facts".to_owned())
        .px(px(16.0))
        .py(px(10.0))
        .gap(px(12.0))
        .children(silenced.map(|words| div().text_meta().child(words)))
        .child(lines().children(facts(ui, node, cx)))
        .children(storage_of(ui, &node.asset_id));
    section(section_title("Details").min_h(px(32.0)), sheet)
}

fn lines() -> Div {
    div().flex().flex_col()
}

fn facts(ui: &Ui, node: &NodeRecord, cx: &Context<DesktopShell>) -> Vec<Div> {
    let id = node.asset_id.as_str();
    let mut rows = Vec::new();
    if !node.platform.trim().is_empty() {
        rows.push(key_value("Platform", platform_label(&node.platform)));
    }
    rows.extend(type_words(node).map(|words| key_value("Type", words)));
    rows.extend(agent_updates::device_rows(ui, id, cx));
    if shares_its_name(ui, node) {
        rows.push(key_value("ID", id.to_owned()));
    }
    rows.extend(groups_of(ui, id, cx).map(|groups| key_value("Groups", groups)));
    rows.extend(services_on(ui, id, cx).map(|services| key_value("Services", services)));
    rows.extend(relations_of(ui, id, cx));
    rows
}

/// Only then does a person need the ID, to tell the two apart.
fn shares_its_name(ui: &Ui, node: &NodeRecord) -> bool {
    let name = ui.state.device_name(&node.asset_id);
    let is_other = |other: &&NodeRecord| other.asset_id != node.asset_id;
    let mut others = ui.state.nodes.iter().filter(is_other);
    others.any(|other| other.name.trim() == name)
}

/// "Terminal, files, metrics": what the agent can do here.
fn features(node: &NodeRecord) -> Option<String> {
    if is_connected(node) {
        return None;
    }
    let words: Vec<String> = node
        .capabilities
        .iter()
        // Every device sends heartbeats. It is not a feature.
        .filter(|name| !name.eq_ignore_ascii_case("heartbeat"))
        // "process.stop" is a detail of another feature.
        .filter(|name| !name.contains('.'))
        .map(|name| match name.as_str() {
            "exec" => "commands".to_owned(),
            name => name.replace(['_', '-'], " "),
        })
        .collect();
    (!words.is_empty()).then(|| title_case(&words.join(", ")))
}

/// Terminal, files and screen, for a person who may use them.
fn open_buttons(
    ui: &Ui,
    node: &NodeRecord,
    cx: &Context<DesktopShell>,
) -> impl Iterator<Item = Stateful<Div>> {
    let target = Target::new(&*node.asset_id, ui.state.device_name(&node.asset_id));
    let terminal_on = target.clone();
    let has_terminal = offers_terminal(node) && ui.state.can("terminal:write");
    let terminal = has_terminal.then(|| {
        secondary_button("device-terminal", "Terminal")
            .on_click(on_click(cx, move |shell, window, cx| {
                shell.open_terminal(terminal_on.clone(), window, cx)
            }))
    });
    let files = files::open_button(ui, node, cx);
    let screen = remote_view::button(ui, node, target, cx);
    [terminal, files, screen].into_iter().flatten()
}

/// The buttons beside the name on the page of a device. What the panel has as a button and what
/// is used less is in the menu.
pub(in crate::views) fn page_buttons(
    ui: &Ui,
    node: &NodeRecord,
    cx: &Context<DesktopShell>,
) -> Vec<AnyElement> {
    let target = Target::new(&*node.asset_id, ui.state.device_name(&node.asset_id));
    let logs_of = target.clone();
    let menu = ActionMenu::new(ui, "device-page-menu", &target.name, cx)
        .item("Logs", move |shell, _, cx| {
            shell.open_logs_of(logs_of.clone(), cx)
        });
    let menu = match power_action(node, &target) {
        Some((_, action)) => menu.hub(action),
        None => menu,
    };
    let menu = with_rare_items(ui, menu, node, &target).build();
    open_buttons(ui, node, cx)
        .map(IntoElement::into_any_element)
        .chain(menu.map(IntoElement::into_any_element))
        .collect()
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

/// The Hub refuses the others: a device whose agent is connected, and one that comes from a
/// connection or a Docker host, which would be back with the next answer of its server.
fn can_be_removed(node: &NodeRecord) -> bool {
    !node.connected && !is_connected(node) && node.platform != "docker"
}

/// Restart for a device that is there, Wake for one that is not, with the id of its button.
fn power_action(node: &NodeRecord, target: &Target) -> Option<(&'static str, HubAction)> {
    if let Some(action) = guest_button(node, target) {
        return Some(("guest-power", action));
    }
    let (id, power) = if has_power(node) {
        ("device-restart", PowerAction::Restart)
    } else if DeviceStatus::parse(&node.status) == DeviceStatus::Offline && !is_connected(node) {
        ("device-wake", PowerAction::Wake)
    } else {
        return None;
    };
    Some((id, HubAction::Power(target.clone(), power)))
}

fn power_button(
    ui: &Ui,
    node: &NodeRecord,
    target: &Target,
    cx: &Context<DesktopShell>,
) -> Option<Stateful<Div>> {
    let (id, action) = power_action(node, target)?;
    hub_button(ui, id, action, ButtonKind::Secondary, cx)
}

/// What is used less, at the end of both menus.
fn with_rare_items<'a>(
    ui: &Ui,
    menu: ActionMenu<'a>,
    node: &NodeRecord,
    target: &Target,
) -> ActionMenu<'a> {
    let has_access = ui.state.admin.devices_with_access.contains(&target.id);
    guest_items(silence_item(menu, target.clone()), node, target)
        .when(has_power(node), |menu| {
            menu.hub(HubAction::Power(target.clone(), PowerAction::ShutDown))
        })
        .when(has_access, |menu| {
            menu.hub(HubAction::RevokeDeviceAccess(target.clone()))
        })
        .when(can_be_removed(node), |menu| {
            menu.hub(HubAction::RemoveDevice(target.clone()))
        })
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
