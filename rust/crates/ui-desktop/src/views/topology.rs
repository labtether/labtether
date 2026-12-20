//! Topology view: node/link list and selected node dependency/impact detail pane.

use gpui::{
    ClickEvent, Context, Div, FontWeight, InteractiveElement, ParentElement, Role, SharedString,
    StatefulInteractiveElement, Styled, div, px,
};
use labtether_ui_kit::{DARK_PALETTE, action_button, metric_cell, status_badge, to_gpui_rgb};
use labtether_ui_state::{InfraState, InfraUiEvent, TopologyEdgeItem, TopologyNodeItem};

use crate::views::{node_status_color, node_status_label};

pub(crate) fn render<V: 'static>(
    state: &InfraState,
    cx: &Context<V>,
    on_event: fn(&mut V, InfraUiEvent, &mut Context<V>),
) -> Div {
    let palette = DARK_PALETTE;
    let counts = state.topology_status_counts();

    div()
        .flex()
        .flex_col()
        .flex_1()
        .gap(px(16.0))
        .child(
            div()
                .text_xl()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(to_gpui_rgb(palette.text_primary))
                .child("Topology"),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .gap(px(12.0))
                .child(metric_cell("Nodes", counts.total.to_string()))
                .child(metric_cell("Online", counts.online.to_string()))
                .child(metric_cell("Degraded", counts.degraded.to_string()))
                .child(metric_cell("Offline", counts.offline.to_string()))
                .child(metric_cell("Links", state.topology_edges.len().to_string())),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .flex_1()
                .gap(px(16.0))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .gap(px(16.0))
                        .child(render_nodes_list(state, cx, on_event))
                        .child(render_edges_list(state)),
                )
                .child(render_detail(state, cx, on_event)),
        )
}

fn render_nodes_list<V: 'static>(
    state: &InfraState,
    cx: &Context<V>,
    on_event: fn(&mut V, InfraUiEvent, &mut Context<V>),
) -> Div {
    let palette = DARK_PALETTE;
    let selected_id = state.selected_topology_node_id.as_deref();
    let mut section = div().flex().flex_col().gap(px(8.0)).child(
        div()
            .text_base()
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(to_gpui_rgb(palette.text_primary))
            .child("Nodes"),
    );

    if state.topology_nodes.is_empty() {
        return section.child(empty_box("No nodes"));
    }

    section = section.children(state.topology_nodes.iter().enumerate().map(|(idx, node)| {
        let is_selected = selected_id == Some(node.id.as_str());
        let (bg, border, hover_bg) = if is_selected {
            (
                palette.surface_selected,
                palette.accent,
                palette.surface_selected,
            )
        } else {
            (palette.panel, palette.border, palette.surface_hover)
        };
        let click_id = node.id.clone();
        let selector_id = node.id.clone();
        let row_id = SharedString::from(format!("topology-node-{idx}-{}", node.id));
        let meta = if node.address.trim().is_empty() {
            node.role.clone()
        } else {
            format!("{} | {}", node.role, node.address)
        };

        div()
            .id(row_id)
            .role(Role::Button)
            .debug_selector(move || format!("topology-node-{selector_id}"))
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .p(px(12.0))
            .gap(px(12.0))
            .rounded(px(6.0))
            .border_1()
            .border_color(to_gpui_rgb(border))
            .bg(to_gpui_rgb(bg))
            .cursor_pointer()
            .hover(move |style| style.bg(to_gpui_rgb(hover_bg)))
            .on_click(cx.listener(move |view, _event: &ClickEvent, _window, cx| {
                on_event(
                    view,
                    InfraUiEvent::SelectTopologyNode(Some(click_id.clone())),
                    cx,
                );
            }))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(to_gpui_rgb(palette.text_primary))
                            .child(SharedString::from(node.name.as_str())),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(to_gpui_rgb(palette.text_secondary))
                            .child(meta),
                    ),
            )
            .child(status_badge(
                node_status_label(&node.status),
                node_status_color(&node.status),
            ))
    }));

    section
}

fn render_edges_list(state: &InfraState) -> Div {
    let palette = DARK_PALETTE;
    let mut section = div().flex().flex_col().gap(px(8.0)).child(
        div()
            .text_base()
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(to_gpui_rgb(palette.text_primary))
            .child("Links"),
    );

    if state.topology_edges.is_empty() {
        return section.child(empty_box("No links"));
    }

    section = section.children(state.topology_edges.iter().map(|edge| {
        let source_name = node_display_name(state, &edge.source_id);
        let target_name = node_display_name(state, &edge.target_id);
        let (badge_label, badge_color) = if edge.degraded {
            ("Degraded", palette.status_warn)
        } else {
            ("Healthy", palette.status_online)
        };
        let meta = match edge.latency_ms {
            Some(ms) => format!("{} | {ms} ms", edge.kind),
            None => edge.kind.clone(),
        };

        div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .p(px(12.0))
            .gap(px(12.0))
            .rounded(px(6.0))
            .border_1()
            .border_color(to_gpui_rgb(palette.border))
            .bg(to_gpui_rgb(palette.panel))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(to_gpui_rgb(palette.text_primary))
                            .child(format!("{source_name} -> {target_name}")),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(to_gpui_rgb(palette.text_secondary))
                            .child(meta),
                    ),
            )
            .child(status_badge(badge_label, badge_color))
    }));

    section
}

fn render_detail<V: 'static>(
    state: &InfraState,
    cx: &Context<V>,
    on_event: fn(&mut V, InfraUiEvent, &mut Context<V>),
) -> Div {
    let palette = DARK_PALETTE;
    let panel = div()
        .flex()
        .flex_col()
        .w(px(340.0))
        .p(px(16.0))
        .gap(px(12.0))
        .rounded(px(6.0))
        .border_1()
        .border_color(to_gpui_rgb(palette.border))
        .bg(to_gpui_rgb(palette.panel));

    let Some(node) = state.selected_topology_node() else {
        return panel.child(
            div()
                .text_sm()
                .text_color(to_gpui_rgb(palette.text_secondary))
                .child("Select a node"),
        );
    };

    let upstream = state.upstream_neighbors(&node.id);
    let downstream = state.downstream_neighbors(&node.id);
    let impact_nodes = state.downstream_impact_nodes(&node.id);
    let address = if node.address.trim().is_empty() {
        SharedString::from("Not set")
    } else {
        SharedString::from(node.address.as_str())
    };
    let group_label = node
        .group_id
        .as_deref()
        .map(SharedString::from)
        .unwrap_or_else(|| SharedString::from("None"));

    panel
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .child(
                    div()
                        .text_lg()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(to_gpui_rgb(palette.text_primary))
                        .child(SharedString::from(node.name.as_str())),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(8.0))
                        .child(status_badge(
                            node_status_label(&node.status),
                            node_status_color(&node.status),
                        ))
                        .child(
                            action_button("topology-clear-selection", "Clear")
                                .debug_selector(|| "topology-clear-selection".to_owned())
                                .on_click(cx.listener(
                                    move |view, _event: &ClickEvent, _window, cx| {
                                        on_event(view, InfraUiEvent::SelectTopologyNode(None), cx);
                                    },
                                )),
                        ),
                ),
        )
        .child(detail_field(
            "Node ID",
            SharedString::from(node.id.as_str()),
        ))
        .child(detail_field("Role", SharedString::from(node.role.as_str())))
        .child(detail_field("Address", address))
        .child(detail_field("Group", group_label))
        .child(render_neighbor_section("Upstream", &upstream, true))
        .child(render_neighbor_section("Downstream", &downstream, false))
        .child(render_impact_section(&impact_nodes))
}

fn render_neighbor_section(
    heading: &'static str,
    neighbors: &[(&TopologyEdgeItem, Option<&TopologyNodeItem>)],
    use_source: bool,
) -> Div {
    let palette = DARK_PALETTE;
    let mut section = div().flex().flex_col().gap(px(6.0)).child(
        div()
            .text_xs()
            .text_color(to_gpui_rgb(palette.text_secondary))
            .child(heading),
    );

    if neighbors.is_empty() {
        return section.child(
            div()
                .text_sm()
                .text_color(to_gpui_rgb(palette.text_secondary))
                .child("None"),
        );
    }

    section = section.children(neighbors.iter().map(|(edge, node)| {
        let fallback_id = if use_source {
            edge.source_id.as_str()
        } else {
            edge.target_id.as_str()
        };
        let label = node.map(|item| item.name.as_str()).unwrap_or(fallback_id);
        let (badge_label, badge_color) = if edge.degraded {
            ("Degraded", palette.status_warn)
        } else {
            ("Healthy", palette.status_online)
        };
        div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .p(px(8.0))
            .gap(px(8.0))
            .rounded(px(4.0))
            .border_1()
            .border_color(to_gpui_rgb(palette.border))
            .bg(to_gpui_rgb(palette.canvas))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .child(
                        div()
                            .text_sm()
                            .text_color(to_gpui_rgb(palette.text_primary))
                            .child(SharedString::from(label)),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(to_gpui_rgb(palette.text_secondary))
                            .child(SharedString::from(edge.kind.as_str())),
                    ),
            )
            .child(status_badge(badge_label, badge_color))
    }));

    section
}

fn render_impact_section(nodes: &[&TopologyNodeItem]) -> Div {
    let palette = DARK_PALETTE;
    let section = div().flex().flex_col().gap(px(6.0)).child(
        div()
            .text_xs()
            .text_color(to_gpui_rgb(palette.text_secondary))
            .child(format!("Downstream Impact ({})", nodes.len())),
    );

    if nodes.is_empty() {
        return section.child(
            div()
                .text_sm()
                .text_color(to_gpui_rgb(palette.text_secondary))
                .child("None"),
        );
    }

    section.child(
        div()
            .flex()
            .flex_row()
            .flex_wrap()
            .gap(px(6.0))
            .children(nodes.iter().map(|node| {
                div()
                    .px(px(8.0))
                    .py(px(2.0))
                    .rounded(px(4.0))
                    .border_1()
                    .border_color(to_gpui_rgb(palette.border))
                    .bg(to_gpui_rgb(palette.canvas))
                    .text_xs()
                    .text_color(to_gpui_rgb(palette.text_primary))
                    .child(SharedString::from(node.name.as_str()))
            })),
    )
}

fn node_display_name<'a>(state: &'a InfraState, id: &'a str) -> &'a str {
    state
        .topology_node(id)
        .map(|node| node.name.as_str())
        .unwrap_or(id)
}

fn empty_box(text: &'static str) -> Div {
    let palette = DARK_PALETTE;
    div()
        .p(px(16.0))
        .rounded(px(6.0))
        .border_1()
        .border_color(to_gpui_rgb(palette.border))
        .bg(to_gpui_rgb(palette.panel))
        .text_sm()
        .text_color(to_gpui_rgb(palette.text_secondary))
        .child(text)
}

fn detail_field(label: &'static str, value: SharedString) -> Div {
    let palette = DARK_PALETTE;
    div()
        .flex()
        .flex_col()
        .gap(px(2.0))
        .child(
            div()
                .text_xs()
                .text_color(to_gpui_rgb(palette.text_secondary))
                .child(label),
        )
        .child(
            div()
                .text_sm()
                .font_weight(FontWeight::MEDIUM)
                .text_color(to_gpui_rgb(palette.text_primary))
                .child(value),
        )
}
