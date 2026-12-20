//! Services view: service catalog table, health badges, and selected service detail panel.

use gpui::{
    ClickEvent, Context, Div, FontWeight, InteractiveElement, ParentElement, Role, SharedString,
    StatefulInteractiveElement, Styled, div, px,
};
use labtether_ui_kit::{DARK_PALETTE, action_button, metric_cell, status_badge, to_gpui_rgb};
use labtether_ui_state::{InfraState, InfraUiEvent, ServiceItem};

use crate::views::{format_unix_timestamp, node_status_color, node_status_label};

pub(crate) fn render<V: 'static>(
    state: &InfraState,
    cx: &Context<V>,
    on_event: fn(&mut V, InfraUiEvent, &mut Context<V>),
) -> Div {
    let palette = DARK_PALETTE;
    let counts = state.service_status_counts();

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
                .child("Services"),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .gap(px(12.0))
                .child(metric_cell("Total", counts.total.to_string()))
                .child(metric_cell("Online", counts.online.to_string()))
                .child(metric_cell("Degraded", counts.degraded.to_string()))
                .child(metric_cell("Offline", counts.offline.to_string())),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .flex_1()
                .gap(px(16.0))
                .child(render_catalog(state, cx, on_event))
                .child(render_detail(state.selected_service(), cx, on_event)),
        )
}

fn render_catalog<V: 'static>(
    state: &InfraState,
    cx: &Context<V>,
    on_event: fn(&mut V, InfraUiEvent, &mut Context<V>),
) -> Div {
    let palette = DARK_PALETTE;
    let selected_id = state.selected_service_id.as_deref();

    let header = div()
        .flex()
        .flex_row()
        .items_center()
        .px(px(12.0))
        .py(px(8.0))
        .gap(px(12.0))
        .rounded(px(6.0))
        .border_1()
        .border_color(to_gpui_rgb(palette.border))
        .bg(to_gpui_rgb(palette.panel))
        .text_xs()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(to_gpui_rgb(palette.text_secondary))
        .child(div().flex_1().min_w(px(120.0)).child("Service"))
        .child(div().w(px(110.0)).child("Host"))
        .child(div().w(px(140.0)).child("Endpoint"))
        .child(div().w(px(72.0)).child("Latency"))
        .child(div().w(px(88.0)).child("Status"));

    let mut column = div().flex().flex_col().flex_1().gap(px(8.0)).child(header);
    if state.services.is_empty() {
        return column.child(
            div()
                .p(px(16.0))
                .rounded(px(6.0))
                .border_1()
                .border_color(to_gpui_rgb(palette.border))
                .bg(to_gpui_rgb(palette.panel))
                .text_sm()
                .text_color(to_gpui_rgb(palette.text_secondary))
                .child("No services"),
        );
    }

    column = column.children(state.services.iter().enumerate().map(|(idx, service)| {
        let is_selected = selected_id == Some(service.id.as_str());
        let (bg, border, hover_bg) = if is_selected {
            (
                palette.surface_selected,
                palette.accent,
                palette.surface_selected,
            )
        } else {
            (palette.panel, palette.border, palette.surface_hover)
        };
        let click_id = service.id.clone();
        let selector_id = service.id.clone();
        let row_id = SharedString::from(format!("service-row-{idx}-{}", service.id));
        let endpoint = service_endpoint(service);
        let latency = format_latency(service.latency_ms);

        div()
            .id(row_id)
            .role(Role::Button)
            .debug_selector(move || format!("service-row-{selector_id}"))
            .flex()
            .flex_row()
            .items_center()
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
                    InfraUiEvent::SelectService(Some(click_id.clone())),
                    cx,
                );
            }))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w(px(120.0))
                    .gap(px(2.0))
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(to_gpui_rgb(palette.text_primary))
                            .child(SharedString::from(service.name.as_str())),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(to_gpui_rgb(palette.text_secondary))
                            .child(SharedString::from(service.protocol.as_str())),
                    ),
            )
            .child(
                div()
                    .w(px(110.0))
                    .text_sm()
                    .text_color(to_gpui_rgb(palette.text_primary))
                    .child(SharedString::from(service.host_name.as_str())),
            )
            .child(
                div()
                    .w(px(140.0))
                    .text_xs()
                    .text_color(to_gpui_rgb(palette.text_secondary))
                    .child(endpoint),
            )
            .child(
                div()
                    .w(px(72.0))
                    .text_xs()
                    .text_color(to_gpui_rgb(palette.text_secondary))
                    .child(latency),
            )
            .child(div().w(px(88.0)).flex().flex_row().child(status_badge(
                node_status_label(&service.status),
                node_status_color(&service.status),
            )))
    }));

    column
}

fn render_detail<V: 'static>(
    selected: Option<&ServiceItem>,
    cx: &Context<V>,
    on_event: fn(&mut V, InfraUiEvent, &mut Context<V>),
) -> Div {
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

    let Some(service) = selected else {
        return panel.child(
            div()
                .text_sm()
                .text_color(to_gpui_rgb(palette.text_secondary))
                .child("Select a service"),
        );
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
                        .child(SharedString::from(service.name.as_str())),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(8.0))
                        .child(status_badge(
                            node_status_label(&service.status),
                            node_status_color(&service.status),
                        ))
                        .child(
                            action_button("service-clear-selection", "Clear")
                                .debug_selector(|| "service-clear-selection".to_owned())
                                .on_click(cx.listener(
                                    move |view, _event: &ClickEvent, _window, cx| {
                                        on_event(view, InfraUiEvent::SelectService(None), cx);
                                    },
                                )),
                        ),
                ),
        )
        .child(detail_field(
            "Service ID",
            SharedString::from(service.id.as_str()),
        ))
        .child(detail_field(
            "Host",
            SharedString::from(format!("{} ({})", service.host_name, service.host_id)),
        ))
        .child(detail_field(
            "Endpoint",
            SharedString::from(service_endpoint(service)),
        ))
        .child(detail_field(
            "Protocol",
            SharedString::from(service.protocol.as_str()),
        ))
        .child(detail_field(
            "Port",
            SharedString::from(service.port.to_string()),
        ))
        .child(detail_field(
            "Latency",
            SharedString::from(format_latency(service.latency_ms)),
        ))
        .child(detail_field(
            "Last Check",
            SharedString::from(format_unix_timestamp(service.last_check_unix)),
        ))
}

fn service_endpoint(service: &ServiceItem) -> String {
    let trimmed = service.endpoint.trim();
    if trimmed.is_empty() {
        format!("{}:{}", service.protocol, service.port)
    } else {
        trimmed.to_owned()
    }
}

fn format_latency(latency_ms: Option<u32>) -> String {
    match latency_ms {
        Some(ms) => format!("{ms} ms"),
        None => "-".to_owned(),
    }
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
