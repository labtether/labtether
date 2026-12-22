//! Groups of devices.

use gpui::{
    AnyElement, Context, Div, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, div, prelude::FluentBuilder, px,
};
use labtether_ui_kit::{
    ButtonKind, TextStyles, clickable, detail_panel, empty_state, list_row, note, solid, tall_row,
    theme, two_lines,
};
use labtether_ui_state::{DeviceStatus, GroupItem, HubAction, Target};

use super::parts::{
    DOT, close_panel, device_state, device_tone, hub_button, list_sheet, on_click, row_dot,
    row_end, state_word,
};
use super::{PageView, Ui};
use crate::DesktopShell;

pub(super) fn render(ui: &Ui, cx: &Context<DesktopShell>) -> PageView {
    let infra = &ui.state.infra;
    let rows = infra
        .groups
        .iter()
        .map(|group| row(ui, group, cx).into_any_element())
        .collect();
    PageView::new(list_sheet(
        ui,
        rows,
        || empty_state("No groups yet", ""),
        cx,
    ))
    .panel(
        infra.selected_group_id.clone().unwrap_or_default(),
        infra.selected_group().map(|group| details(ui, group, cx)),
    )
}

/// "Maintenance until 14:00", while a window is open.
fn maintenance(ui: &Ui, group: &GroupItem) -> Option<String> {
    let until = group
        .maintenance_until_unix
        .filter(|&until| until > ui.clock.now_unix())?;
    Some(format!("Maintenance until {}", ui.clock.short(until)))
}

fn row(ui: &Ui, group: &GroupItem, cx: &Context<DesktopShell>) -> impl IntoElement {
    let id = group.id.clone();
    let selected = ui.state.infra.selected_group_id.as_deref() == Some(id.as_str());
    let members = match group.member_ids.len() {
        0 => "No devices".to_owned(),
        1 => "1 device".to_owned(),
        count => format!("{count} devices"),
    };
    let detail = if group.description.is_empty() {
        members
    } else {
        format!("{members}{DOT}{}", group.description)
    };
    clickable(tall_row(format!("group-row-{id}")), selected)
        .child(two_lines(SharedString::from(group.name.clone()), detail))
        .children(maintenance(ui, group).map(row_end))
        .on_click(on_click(cx, move |shell, _, cx| {
            shell.state.infra.selected_group_id = Some(id.clone());
            cx.notify();
        }))
}

fn details(ui: &Ui, group: &GroupItem, cx: &Context<DesktopShell>) -> Div {
    let open = maintenance(ui, group);
    let toggle = hub_button(
        ui,
        "group-maintenance",
        HubAction::SetMaintenance(Target::new(&*group.id, &*group.name), open.is_none()),
        ButtonKind::Secondary,
        cx,
    );
    let members: Vec<AnyElement> = group
        .member_ids
        .iter()
        .map(|id| member(ui, id, cx))
        .collect();
    detail_panel(group.name.clone(), close_panel(cx))
        .debug_selector(|| "group-detail".to_owned())
        .when(!group.description.is_empty(), |panel| {
            panel.child(
                div()
                    .text_body()
                    .text_color(solid(theme().text2))
                    .child(group.description.clone()),
            )
        })
        .children(open.map(|words| div().text_meta().child(words)))
        .children(toggle.map(|button| div().flex().child(button)))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(div().text_micro().child("Devices"))
                .when(members.is_empty(), |list| {
                    list.child(note("No devices in this group").px(px(0.0)))
                })
                .children(members),
        )
}

fn member(ui: &Ui, id: &str, cx: &Context<DesktopShell>) -> AnyElement {
    let name = SharedString::from(ui.state.device_name(id).to_owned());
    let label = div()
        .flex_1()
        .min_w(px(0.0))
        .text_name()
        .truncate()
        .child(name);
    let Some(node) = ui.state.node(id) else {
        return div().py(px(8.0)).child(label).into_any_element();
    };
    let status = DeviceStatus::parse(&node.status);
    let tone = device_tone(status);
    let opened = id.to_owned();
    clickable(list_row(format!("group-member-{id}")), false)
        .mx(px(-12.0))
        .when(status.is_problem(), |row| row.child(row_dot(tone)))
        .child(label)
        .when(status.is_problem(), |row| {
            row.child(state_word(tone, device_state(ui.clock, node)))
        })
        .on_click(on_click(cx, move |shell, _, cx| {
            shell.open_device(&opened, cx)
        }))
        .into_any_element()
}
