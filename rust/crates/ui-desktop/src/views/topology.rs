//! Topology: which device runs on which, and what stops when one goes offline.

use gpui::{
    AnyElement, Context, Div, InteractiveElement, ParentElement, StatefulInteractiveElement,
    Styled, div, prelude::FluentBuilder, px,
};
use labtether_client_core::record_edits::RecordKind as Kind;
use labtether_ui_kit::{TextStyles, detail_panel, empty_state, key_value, secondary_button, small};
use labtether_ui_state::forms::records::{LinkForm, RecordKind};
use labtether_ui_state::{DeviceStatus, HubAction, NodeSummary, Target};

use super::fleet_map;
use super::frame::PANEL_WIDTH;
use super::parts::{
    ActionMenu, close_panel, device_link, device_state, device_tone, link_list, no_rows, on_click,
    state_word,
};
use super::record_buttons::{edit_item, opens_new};
use super::{PageView, Ui};
use crate::DesktopShell;

/// How much of the map the first frame draws.
const FIRST_HEIGHT: f32 = 2_000.0;

pub(super) fn render(ui: &Ui, cx: &Context<DesktopShell>) -> PageView {
    let state = ui.state;
    let map = state.infra.map();
    let chosen = state.infra.selected_topology_node_id.as_deref();
    let chosen = chosen.and_then(|id| state.node(id));
    if map.clusters.is_empty() {
        return PageView::new(no_rows(ui, || empty_state("No devices yet", ""), cx));
    }
    let width = match chosen {
        Some(_) => ui.page_width - PANEL_WIDTH,
        None => ui.page_width,
    };
    // Scrolling draws the page again, with the devices that come into view.
    // GPUI pulls a scroll past the end back only after this, so the end counts here already.
    let end = f32::from(ui.map_scroll.max_offset().y);
    let top = (-f32::from(ui.map_scroll.offset().y)).clamp(0.0, end.max(0.0));
    let height = match f32::from(ui.map_scroll.bounds().size.height) {
        // Nothing was drawn yet.
        0.0 => FIRST_HEIGHT,
        height => height,
    };
    PageView::filling(
        div()
            .id("topology-map")
            .size_full()
            .overflow_y_scroll()
            .restrict_scroll_to_axis()
            .track_scroll(ui.map_scroll)
            .child(fleet_map::draw(ui, map, width, Some(top..top + height), cx)),
    )
    .panel(
        chosen.map_or_else(String::new, |node| node.asset_id.clone()),
        chosen.map(|node| details(ui, node, cx)),
    )
}

fn details(ui: &Ui, node: &NodeSummary, cx: &Context<DesktopShell>) -> Div {
    let id = node.asset_id.as_str();
    let name = ui.state.device_name(id).to_owned();
    let tone = device_tone(DeviceStatus::parse(&node.status));
    let relations = relations(ui, id, cx);
    let affected: Vec<AnyElement> = ui
        .state
        .infra
        .topology
        .affected_by(id)
        .into_iter()
        .map(|other| device_link(ui, format!("affected-{other}"), other, "", cx))
        .collect();
    let (opened, linked) = (node.asset_id.clone(), node.asset_id.clone());
    detail_panel(name.clone(), close_panel(cx))
        .debug_selector(|| "topology-detail".to_owned())
        .child(state_word(tone, device_state(ui.clock, node)))
        .child(
            div()
                .flex()
                .flex_row()
                .gap(px(8.0))
                .child(
                    small(secondary_button("topology-open-device", "Open device")).on_click(
                        on_click(cx, move |shell, _, cx| shell.open_device(&opened, cx)),
                    ),
                )
                .children(ui.state.may_save(Kind::Link).then(|| {
                    let form = move || RecordKind::Link(LinkForm::of(&linked));
                    opens_new(small(secondary_button("new-link", "New link")), form, cx)
                })),
        )
        .child(if relations.is_empty() {
            div().text_meta().child("Not linked to another device")
        } else {
            div().flex().flex_col().children(relations)
        })
        .when(!affected.is_empty(), |panel| {
            panel.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .child(
                        div()
                            .text_micro()
                            .child(format!("Affected if {name} goes offline")),
                    )
                    .child(link_list(affected)),
            )
        })
}

/// "Runs on pve01": one line for each link, with a menu to change or delete the link.
fn relations(ui: &Ui, id: &str, cx: &Context<DesktopShell>) -> Vec<Div> {
    let links = ui.state.infra.topology.links_of(id);
    let line = |link: labtether_ui_state::Link| {
        let name = ui.state.device_name(link.other_id);
        let what = format!("the link to {name}");
        let menu = ActionMenu::new(ui, format!("link-menu-{}", link.edge_id), &what, cx);
        let edge = ui.state.infra.topology.edge(link.edge_id);
        let menu = menu
            .when(edge.is_some_and(|edge| !edge.is_read_only), |menu| {
                edit_item(menu, ui, Kind::Link, link.edge_id)
                    .hub(HubAction::DeleteLink(Target::new(link.edge_id, what)))
            })
            .build();
        let device = device_link(
            ui,
            format!("topology-link-{}", link.edge_id),
            link.other_id,
            "",
            cx,
        );
        key_value(
            link.word,
            div()
                .flex()
                .flex_row()
                .items_start()
                .child(div().flex().flex_1().min_w(px(0.0)).child(device))
                .children(menu.map(|menu| div().flex_none().mt(px(-4.0)).child(menu))),
        )
    };
    links.into_iter().map(line).collect()
}
