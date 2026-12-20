//! Devices view: clickable device inventory list and selected device detail panel.

use gpui::{
    ClickEvent, Context, Div, FontWeight, InteractiveElement, ParentElement, Role, SharedString,
    StatefulInteractiveElement, Styled, div, px,
};
use labtether_ui_kit::{DARK_PALETTE, status_badge, to_gpui_rgb};
use labtether_ui_state::{DesktopState, NodeSummary};

use crate::DesktopShell;
use crate::views::{format_unix_timestamp, node_status_color, node_status_label};

pub(crate) fn render(state: &DesktopState, cx: &Context<DesktopShell>) -> Div {
    let palette = DARK_PALETTE;
    let nodes = state.filtered_nodes();
    let selected_id = state.selected_asset_id.as_deref();

    let mut list_column = div().flex().flex_col().flex_1().gap(px(8.0));
    if nodes.is_empty() {
        list_column = list_column.child(
            div()
                .p(px(16.0))
                .rounded(px(6.0))
                .border_1()
                .border_color(to_gpui_rgb(palette.border))
                .bg(to_gpui_rgb(palette.panel))
                .text_sm()
                .text_color(to_gpui_rgb(palette.text_secondary))
                .child("No devices"),
        );
    } else {
        list_column = list_column.children(nodes.into_iter().enumerate().map(|(idx, node)| {
            let is_selected = selected_id == Some(node.asset_id.as_str());
            let (bg, border, hover_bg) = if is_selected {
                (
                    palette.surface_selected,
                    palette.accent,
                    palette.surface_selected,
                )
            } else {
                (palette.panel, palette.border, palette.surface_hover)
            };
            let click_id = node.asset_id.clone();
            let selector_id = node.asset_id.clone();
            let row_id = SharedString::from(format!("device-row-{idx}-{}", node.asset_id));

            div()
                .id(row_id)
                .role(Role::Button)
                .debug_selector(move || format!("device-row-{selector_id}"))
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
                .on_click(cx.listener(move |shell, _event: &ClickEvent, _window, cx| {
                    shell.select_node(Some(click_id.clone()), cx);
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
                                .child(SharedString::from(node.platform.as_str())),
                        ),
                )
                .child(status_badge(
                    node_status_label(&node.status),
                    node_status_color(&node.status),
                ))
        }));
    }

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
                .child("Devices"),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .flex_1()
                .gap(px(16.0))
                .child(list_column)
                .child(render_detail(state.selected_node())),
        )
}

fn render_detail(selected: Option<&NodeSummary>) -> Div {
    let palette = DARK_PALETTE;
    let panel = div()
        .flex()
        .flex_col()
        .w(px(320.0))
        .p(px(16.0))
        .gap(px(12.0))
        .rounded(px(6.0))
        .border_1()
        .border_color(to_gpui_rgb(palette.border))
        .bg(to_gpui_rgb(palette.panel));

    let Some(node) = selected else {
        return panel.child(
            div()
                .text_sm()
                .text_color(to_gpui_rgb(palette.text_secondary))
                .child("Select a device"),
        );
    };

    let capabilities = if node.capabilities.is_empty() {
        div()
            .text_sm()
            .text_color(to_gpui_rgb(palette.text_secondary))
            .child("None")
    } else {
        div()
            .flex()
            .flex_row()
            .flex_wrap()
            .gap(px(6.0))
            .children(node.capabilities.iter().map(|cap| {
                div()
                    .px(px(8.0))
                    .py(px(2.0))
                    .rounded(px(4.0))
                    .border_1()
                    .border_color(to_gpui_rgb(palette.border))
                    .bg(to_gpui_rgb(palette.canvas))
                    .text_xs()
                    .text_color(to_gpui_rgb(palette.text_primary))
                    .child(SharedString::from(cap.as_str()))
            }))
    };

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
                .child(status_badge(
                    node_status_label(&node.status),
                    node_status_color(&node.status),
                )),
        )
        .child(detail_field(
            "Asset ID",
            SharedString::from(node.asset_id.as_str()),
        ))
        .child(detail_field(
            "Platform",
            SharedString::from(node.platform.as_str()),
        ))
        .child(detail_field(
            "Last Seen",
            SharedString::from(format_unix_timestamp(node.last_seen_unix)),
        ))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(6.0))
                .child(
                    div()
                        .text_xs()
                        .text_color(to_gpui_rgb(palette.text_secondary))
                        .child("Capabilities"),
                )
                .child(capabilities),
        )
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
