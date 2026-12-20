//! Containers view: inventory list, running/all filter, and Start/Stop/Restart actions.

use gpui::{
    ClickEvent, Context, Div, FontWeight, InteractiveElement, ParentElement, Role, SharedString,
    StatefulInteractiveElement, Styled, div, px,
};
use labtether_ui_kit::{DARK_PALETTE, Rgb, action_button, metric_cell, status_badge, to_gpui_rgb};
use labtether_ui_state::{ContainerAction, ContainerItem, InfraState, InfraUiEvent};

pub(crate) fn render<V: 'static>(
    state: &InfraState,
    cx: &Context<V>,
    on_event: fn(&mut V, InfraUiEvent, &mut Context<V>),
) -> Div {
    let palette = DARK_PALETTE;
    let counts = state.container_counts();
    let containers = state.filtered_containers();

    let header = div()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(12.0))
        .child(
            div()
                .text_xl()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(to_gpui_rgb(palette.text_primary))
                .child("Containers"),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .gap(px(8.0))
                .child(
                    filter_button(
                        "containers-filter-all",
                        "All",
                        !state.containers_running_only,
                    )
                    .debug_selector(|| "containers-filter-all".to_owned())
                    .on_click(cx.listener(
                        move |view, _event: &ClickEvent, _window, cx| {
                            on_event(view, InfraUiEvent::SetContainersRunningOnly(false), cx);
                        },
                    )),
                )
                .child(
                    filter_button(
                        "containers-filter-running",
                        "Running",
                        state.containers_running_only,
                    )
                    .debug_selector(|| "containers-filter-running".to_owned())
                    .on_click(cx.listener(
                        move |view, _event: &ClickEvent, _window, cx| {
                            on_event(view, InfraUiEvent::SetContainersRunningOnly(true), cx);
                        },
                    )),
                ),
        );

    let mut body = div()
        .flex()
        .flex_col()
        .flex_1()
        .gap(px(16.0))
        .child(header)
        .child(
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .gap(px(12.0))
                .child(metric_cell("Total", counts.total.to_string()))
                .child(metric_cell("Running", counts.running.to_string()))
                .child(metric_cell("Degraded", counts.degraded.to_string()))
                .child(metric_cell("Stopped", counts.stopped.to_string())),
        );

    if let Some((container_id, action)) = &state.last_container_action {
        let name = state
            .containers
            .iter()
            .find(|item| item.id == *container_id)
            .map(|item| item.name.as_str())
            .unwrap_or(container_id.as_str());
        body = body.child(
            div()
                .p(px(12.0))
                .rounded(px(6.0))
                .border_1()
                .border_color(to_gpui_rgb(palette.border))
                .bg(to_gpui_rgb(palette.panel))
                .text_sm()
                .text_color(to_gpui_rgb(palette.text_primary))
                .child(format!("Requested {} on {name}", action.label())),
        );
    }

    let mut list = div().flex().flex_col().gap(px(8.0));
    if containers.is_empty() {
        let empty = if state.containers_running_only {
            "No running containers"
        } else {
            "No containers"
        };
        list = list.child(
            div()
                .p(px(16.0))
                .rounded(px(6.0))
                .border_1()
                .border_color(to_gpui_rgb(palette.border))
                .bg(to_gpui_rgb(palette.panel))
                .text_sm()
                .text_color(to_gpui_rgb(palette.text_secondary))
                .child(empty),
        );
    } else {
        list = list.children(
            containers
                .into_iter()
                .enumerate()
                .map(|(idx, container)| render_container_row(idx, container, cx, on_event)),
        );
    }

    body.child(list)
}

fn render_container_row<V: 'static>(
    idx: usize,
    container: &ContainerItem,
    cx: &Context<V>,
    on_event: fn(&mut V, InfraUiEvent, &mut Context<V>),
) -> Div {
    let palette = DARK_PALETTE;
    let (badge_label, badge_color) = container_status_badge(&container.status);
    let ports = if container.ports.is_empty() {
        "no ports".to_owned()
    } else {
        container.ports.join(", ")
    };
    let meta = format!(
        "{} | {} | {} | {}",
        container.host_name,
        container.image,
        ports,
        format_uptime(container.uptime_secs)
    );

    let normalized = container.status.trim().to_ascii_lowercase();
    let actions: &[ContainerAction] = match normalized.as_str() {
        "running" | "healthy" => &[ContainerAction::Stop, ContainerAction::Restart],
        "stopped" | "exited" | "dead" => &[ContainerAction::Start],
        _ => &[
            ContainerAction::Start,
            ContainerAction::Stop,
            ContainerAction::Restart,
        ],
    };

    let action_controls = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.0))
        .children(actions.iter().copied().map(|action| {
            let slug = action_slug(action);
            let click_id = container.id.clone();
            let selector_id = container.id.clone();
            let button_id = SharedString::from(format!("container-{slug}-{idx}-{}", container.id));

            action_button(button_id, action.label())
                .debug_selector(move || format!("container-{slug}-{selector_id}"))
                .on_click(cx.listener(move |view, _event: &ClickEvent, _window, cx| {
                    on_event(
                        view,
                        InfraUiEvent::RequestContainerAction {
                            container_id: click_id.clone(),
                            action,
                        },
                        cx,
                    );
                }))
        }));

    div()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .p(px(14.0))
        .gap(px(12.0))
        .rounded(px(6.0))
        .border_1()
        .border_color(to_gpui_rgb(palette.border))
        .bg(to_gpui_rgb(palette.panel))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(4.0))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(8.0))
                        .child(
                            div()
                                .text_sm()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(to_gpui_rgb(palette.text_primary))
                                .child(SharedString::from(container.name.as_str())),
                        )
                        .child(status_badge(badge_label, badge_color)),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(to_gpui_rgb(palette.text_secondary))
                        .child(meta),
                ),
        )
        .child(action_controls)
}

fn filter_button(id: &'static str, label: &'static str, active: bool) -> gpui::Stateful<Div> {
    let palette = DARK_PALETTE;
    let (bg, border, text, hover_bg) = if active {
        (
            palette.surface_selected,
            palette.accent,
            palette.text_primary,
            palette.surface_selected,
        )
    } else {
        (
            palette.panel,
            palette.border,
            palette.text_secondary,
            palette.surface_hover,
        )
    };

    div()
        .id(id)
        .role(Role::Button)
        .flex()
        .items_center()
        .justify_center()
        .px(px(12.0))
        .py(px(6.0))
        .rounded(px(6.0))
        .border_1()
        .border_color(to_gpui_rgb(border))
        .bg(to_gpui_rgb(bg))
        .text_color(to_gpui_rgb(text))
        .text_sm()
        .font_weight(FontWeight::MEDIUM)
        .cursor_pointer()
        .hover(move |style| style.bg(to_gpui_rgb(hover_bg)))
        .child(label)
}

fn action_slug(action: ContainerAction) -> &'static str {
    match action {
        ContainerAction::Start => "start",
        ContainerAction::Stop => "stop",
        ContainerAction::Restart => "restart",
    }
}

fn container_status_badge(status: &str) -> (&'static str, Rgb) {
    match status.trim().to_ascii_lowercase().as_str() {
        "running" | "healthy" => ("Running", DARK_PALETTE.status_online),
        "restarting" => ("Restarting", DARK_PALETTE.status_warn),
        "paused" => ("Paused", DARK_PALETTE.status_warn),
        "degraded" | "warning" | "warn" => ("Degraded", DARK_PALETTE.status_warn),
        _ => ("Stopped", DARK_PALETTE.text_secondary),
    }
}

fn format_uptime(secs: u64) -> String {
    if secs == 0 {
        return "uptime 0m".to_owned();
    }
    let days = secs / 86_400;
    let hours = (secs % 86_400) / 3_600;
    let minutes = (secs % 3_600) / 60;
    if days > 0 {
        format!("up {days}d {hours}h")
    } else if hours > 0 {
        format!("up {hours}h {minutes}m")
    } else {
        format!("up {minutes}m")
    }
}
