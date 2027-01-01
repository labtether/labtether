//! Topology: which device runs on which, and what stops when one goes offline.

use gpui::{
    AnyElement, Context, Div, InteractiveElement, ParentElement, StatefulInteractiveElement,
    Styled, div, prelude::FluentBuilder, px,
};
use labtether_client_core::record_edits::RecordKind as Kind;
use labtether_ui_kit::{
    TextStyles, detail_panel, empty_state, key_value, primary_button, secondary_button, small,
};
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
/// The order of the links in the details.
const WORDS: [&str; 8] = [
    "Runs on",
    "Hosts",
    "Depends on",
    "Needed by",
    "Connected to",
    "Replicates to",
    "Replica of",
    "Linked to",
];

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
    let linked = chosen.map(|node| node.asset_id.clone());
    let new_link = move || {
        let mut link = LinkForm::of(linked.as_deref().unwrap_or_default());
        link.source = linked.clone();
        RecordKind::Link(link)
    };
    let new_link = ui.state.may_save(Kind::Link).then(|| {
        let button = primary_button("new-link", "New link");
        opens_new(button, new_link, cx)
    });
    let page = PageView::filling(
        div()
            .id("topology-map")
            .size_full()
            .overflow_y_scroll()
            .restrict_scroll_to_axis()
            .track_scroll(ui.map_scroll)
            .child(fleet_map::draw(ui, map, width, Some(top..top + height), cx)),
    );
    let page = match new_link {
        Some(button) => page.action(button),
        None => page,
    };
    page.panel(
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
    let opened = node.asset_id.clone();
    detail_panel(name.clone(), close_panel(cx))
        .debug_selector(|| "topology-detail".to_owned())
        .child(state_word(tone, device_state(ui.clock, node)))
        .child(
            div().flex().child(
                small(secondary_button("topology-open-device", "Open device"))
                    .on_click(on_click(cx, move |shell, _, cx| {
                        shell.open_device(&opened, cx)
                    })),
            ),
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
    let mut links = ui.state.infra.topology.links_of(id);
    links.sort_by_cached_key(|link| {
        let place = WORDS.iter().position(|word| *word == link.word);
        (place, ui.state.device_name(link.other_id).to_owned())
    });
    let mut above = "";
    let line = |link: labtether_ui_state::Link| {
        // Said once for the links of one kind.
        let word = if above == link.word { "" } else { link.word };
        above = link.word;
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
            word,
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
