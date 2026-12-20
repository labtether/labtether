//! Overlay modal dialogs for power confirmations, drafts, and connection settings.

use gpui::{
    ClickEvent, Context, Div, FontWeight, InteractiveElement, ParentElement, Role, SharedString,
    Stateful, StatefulInteractiveElement, Styled, div, px, rgba,
};
use labtether_ui_kit::{
    DARK_PALETTE, action_button, filter_pill, key_value_row, status_badge, to_gpui_rgb,
};
use labtether_ui_state::{
    ActiveModal, ModalState, ModalUiEvent, PowerActionKind, SILENCE_DURATION_PRESETS,
};

pub(crate) fn render<V: 'static>(
    state: &ModalState,
    cx: &Context<V>,
    on_event: fn(&mut V, ModalUiEvent, &mut Context<V>),
) -> Div {
    let Some(active) = state.active.as_ref() else {
        return div().hidden();
    };

    let palette = DARK_PALETTE;
    let backdrop = div()
        .id("modal-backdrop")
        .debug_selector(|| "modal-backdrop".to_owned())
        .absolute()
        .inset_0()
        .bg(rgba((palette.canvas.hex() << 8) | 0xcc))
        .occlude()
        .on_click(cx.listener(move |view, _event: &ClickEvent, _window, cx| {
            on_event(view, ModalUiEvent::Close, cx);
        }));

    let (header, body, submit_label, destructive) = match active {
        ActiveModal::ConfirmPower {
            asset_id,
            asset_name,
            action,
        } => {
            let (title, badge_label, badge_color) = power_header_meta(*action);
            (
                render_header(title, Some((badge_label, badge_color))),
                render_confirm_power_body(asset_id, asset_name, *action),
                action.confirm_label(),
                action.is_destructive(),
            )
        }
        ActiveModal::CreateGroup {
            name,
            description,
            error,
        } => (
            render_header("Create group", None),
            render_create_group_body(name, description, error.as_deref()),
            "Create Group",
            false,
        ),
        ActiveModal::CreateSilence {
            asset_id,
            asset_name,
            reason,
            duration_minutes,
            error,
        } => (
            render_header("Silence alerts", None),
            render_create_silence_body(
                asset_id,
                asset_name,
                reason,
                *duration_minutes,
                error.as_deref(),
                cx,
                on_event,
            ),
            "Create Silence",
            false,
        ),
        ActiveModal::EditConnection {
            hub_url,
            strict_pq,
            error,
        } => (
            render_header("Hub connection", None),
            render_edit_connection_body(hub_url, *strict_pq, error.as_deref(), cx, on_event),
            "Save Connection",
            false,
        ),
    };

    let dialog = div()
        .id("modal-dialog")
        .role(Role::Dialog)
        .debug_selector(|| "modal-dialog".to_owned())
        .flex()
        .flex_col()
        .w_full()
        .max_w(px(520.0))
        .rounded(px(6.0))
        .border_1()
        .border_color(to_gpui_rgb(palette.border))
        .bg(to_gpui_rgb(palette.panel))
        .shadow_lg()
        .overflow_hidden()
        .occlude()
        .child(header)
        .child(body)
        .child(render_footer(submit_label, destructive, cx, on_event));

    div()
        .absolute()
        .inset_0()
        .flex()
        .flex_col()
        .items_center()
        .pt(px(96.0))
        .px(px(24.0))
        .child(backdrop)
        .child(dialog)
}

fn power_header_meta(
    action: PowerActionKind,
) -> (&'static str, &'static str, labtether_ui_kit::Rgb) {
    match action {
        PowerActionKind::Reboot => ("Reboot host", "Destructive", DARK_PALETTE.status_error),
        PowerActionKind::Shutdown => ("Shut down host", "Destructive", DARK_PALETTE.status_error),
        PowerActionKind::WakeOnLan => ("Send Wake-on-LAN", "Power", DARK_PALETTE.accent),
    }
}

fn render_header(title: &'static str, badge: Option<(&'static str, labtether_ui_kit::Rgb)>) -> Div {
    let palette = DARK_PALETTE;
    let mut header = div()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(12.0))
        .p(px(16.0))
        .border_b_1()
        .border_color(to_gpui_rgb(palette.border))
        .child(
            div()
                .text_base()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(to_gpui_rgb(palette.text_primary))
                .child(title),
        );
    if let Some((label, color)) = badge {
        header = header.child(status_badge(label, color));
    }
    header
}

fn render_confirm_power_body(asset_id: &str, asset_name: &str, action: PowerActionKind) -> Div {
    let mut body = body_container();
    body = append_host_rows(body, asset_id, asset_name);
    body.child(key_value_row("Action", action.label()))
}

fn render_create_group_body(name: &str, description: &str, error: Option<&str>) -> Div {
    let mut body = body_container()
        .child(render_field_box("Name", name, "Enter group name"))
        .child(render_field_box(
            "Description",
            description,
            "Optional description",
        ));
    if let Some(msg) = error {
        body = body.child(render_error(msg));
    }
    body
}

fn render_create_silence_body<V: 'static>(
    asset_id: &str,
    asset_name: &str,
    reason: &str,
    duration_minutes: u32,
    error: Option<&str>,
    cx: &Context<V>,
    on_event: fn(&mut V, ModalUiEvent, &mut Context<V>),
) -> Div {
    let palette = DARK_PALETTE;
    let presets = div().flex().flex_row().flex_wrap().gap(px(8.0)).children(
        SILENCE_DURATION_PRESETS.into_iter().map(|minutes| {
            let selector = format!("modal-duration-{minutes}");
            let label = duration_label(minutes);
            let active = duration_minutes == minutes;
            filter_pill(SharedString::from(selector.clone()), label, active)
                .debug_selector(move || selector.clone())
                .on_click(cx.listener(move |view, _event: &ClickEvent, _window, cx| {
                    on_event(view, ModalUiEvent::SetDurationMinutes(minutes), cx);
                }))
        }),
    );

    let mut body = body_container();
    body = append_host_rows(body, asset_id, asset_name)
        .child(render_field_box("Reason", reason, "Enter silence reason"))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(6.0))
                .child(
                    div()
                        .text_xs()
                        .text_color(to_gpui_rgb(palette.text_secondary))
                        .child("Duration"),
                )
                .child(presets),
        );
    if let Some(msg) = error {
        body = body.child(render_error(msg));
    }
    body
}

fn render_edit_connection_body<V: 'static>(
    hub_url: &str,
    strict_pq: bool,
    error: Option<&str>,
    cx: &Context<V>,
    on_event: fn(&mut V, ModalUiEvent, &mut Context<V>),
) -> Div {
    let palette = DARK_PALETTE;
    let (pq_status, pq_color, toggle_label) = if strict_pq {
        ("Required", palette.status_online, "Disable")
    } else {
        ("Off", palette.status_warn, "Enable")
    };

    let mut body = body_container()
        .child(render_field_box(
            "Hub URL",
            hub_url,
            "https://hub.example.com",
        ))
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(12.0))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(8.0))
                        .child(
                            div()
                                .text_xs()
                                .text_color(to_gpui_rgb(palette.text_secondary))
                                .child("Strict PQ TLS"),
                        )
                        .child(status_badge(pq_status, pq_color)),
                )
                .child(
                    filter_pill("modal-toggle-strict-pq", toggle_label, strict_pq)
                        .debug_selector(|| "modal-toggle-strict-pq".to_owned())
                        .on_click(cx.listener(move |view, _event: &ClickEvent, _window, cx| {
                            on_event(view, ModalUiEvent::ToggleStrictPq, cx);
                        })),
                ),
        );
    if let Some(msg) = error {
        body = body.child(render_error(msg));
    }
    body
}

fn render_footer<V: 'static>(
    submit_label: &'static str,
    destructive: bool,
    cx: &Context<V>,
    on_event: fn(&mut V, ModalUiEvent, &mut Context<V>),
) -> Div {
    div()
        .flex()
        .flex_row()
        .items_center()
        .justify_end()
        .gap(px(8.0))
        .p(px(16.0))
        .child(
            action_button("modal-cancel", "Cancel")
                .debug_selector(|| "modal-cancel".to_owned())
                .on_click(cx.listener(move |view, _event: &ClickEvent, _window, cx| {
                    on_event(view, ModalUiEvent::Close, cx);
                })),
        )
        .child(
            submit_button(submit_label, destructive).on_click(cx.listener(
                move |view, _event: &ClickEvent, _window, cx| {
                    on_event(view, ModalUiEvent::Submit, cx);
                },
            )),
        )
}

fn submit_button(label: &'static str, destructive: bool) -> Stateful<Div> {
    let palette = DARK_PALETTE;
    let (bg, border, text, hover_bg, hover_border) = if destructive {
        (
            palette.canvas,
            palette.status_error,
            palette.status_error,
            palette.surface_hover,
            palette.status_error,
        )
    } else {
        (
            palette.accent,
            palette.accent,
            palette.text_on_accent,
            palette.accent,
            palette.text_primary,
        )
    };

    div()
        .id("modal-submit")
        .role(Role::Button)
        .debug_selector(|| "modal-submit".to_owned())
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
        .font_weight(FontWeight::SEMIBOLD)
        .cursor_pointer()
        .hover(move |style| {
            style
                .bg(to_gpui_rgb(hover_bg))
                .border_color(to_gpui_rgb(hover_border))
        })
        .child(label)
}

fn body_container() -> Div {
    div()
        .flex()
        .flex_col()
        .p(px(16.0))
        .gap(px(12.0))
        .border_b_1()
        .border_color(to_gpui_rgb(DARK_PALETTE.border))
}

fn append_host_rows(mut body: Div, asset_id: &str, asset_name: &str) -> Div {
    let trimmed_id = asset_id.trim();
    let trimmed_name = asset_name.trim();
    let display_name = if trimmed_name.is_empty() {
        trimmed_id
    } else {
        trimmed_name
    };
    body = body.child(key_value_row("Host", SharedString::from(display_name)));
    if !trimmed_id.is_empty() && trimmed_id != display_name {
        body = body.child(key_value_row("Device ID", SharedString::from(trimmed_id)));
    }
    body
}

fn render_field_box(label: &'static str, value: &str, placeholder: &'static str) -> Div {
    let palette = DARK_PALETTE;
    let (display, color) = if value.trim().is_empty() {
        (SharedString::from(placeholder), palette.text_secondary)
    } else {
        (SharedString::from(value), palette.text_primary)
    };
    div()
        .flex()
        .flex_col()
        .gap(px(6.0))
        .child(
            div()
                .text_xs()
                .text_color(to_gpui_rgb(palette.text_secondary))
                .child(label),
        )
        .child(
            div()
                .px(px(10.0))
                .py(px(6.0))
                .rounded(px(4.0))
                .border_1()
                .border_color(to_gpui_rgb(palette.border))
                .bg(to_gpui_rgb(palette.canvas))
                .text_sm()
                .text_color(to_gpui_rgb(color))
                .child(display),
        )
}

fn render_error(message: &str) -> Div {
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(10.0))
        .child(status_badge("Invalid", DARK_PALETTE.status_error))
        .child(
            div()
                .text_sm()
                .text_color(to_gpui_rgb(DARK_PALETTE.status_error))
                .child(SharedString::from(message)),
        )
}

fn duration_label(minutes: u32) -> &'static str {
    match minutes {
        15 => "15m",
        60 => "1h",
        240 => "4h",
        1440 => "24h",
        _ => "Custom",
    }
}
