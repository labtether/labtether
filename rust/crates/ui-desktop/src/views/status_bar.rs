//! Top shell header bar and bounded bottom-right toast notification stack.

use std::net::IpAddr;

use gpui::{
    ClickEvent, Context, Div, FontWeight, InteractiveElement, ParentElement, Role, SharedString,
    StatefulInteractiveElement, Styled, div, px,
};
use labtether_ui_kit::{DARK_PALETTE, Rgb, action_button, status_badge, to_gpui_rgb};
use labtether_ui_state::{
    ConnectionState, DesktopState, NotificationState, NotificationUiEvent, ToastItem, ToastLevel,
};

pub(crate) fn render_header_bar<V: 'static>(
    state: &DesktopState,
    cx: &Context<V>,
    on_open_palette: fn(&mut V, &mut Context<V>),
    on_open_alerts: fn(&mut V, &mut Context<V>),
) -> Div {
    let palette = DARK_PALETTE;
    let (badge_label, badge_color) = transport_badge(state);
    let unack_count = state.fleet_counts().active_alerts;
    let (alert_border, alert_bg, alert_text) = if unack_count > 0 {
        (palette.status_error, palette.canvas, palette.status_error)
    } else {
        (palette.border, palette.panel, palette.text_secondary)
    };

    let left = div()
        .flex()
        .flex_row()
        .items_center()
        .min_w(px(0.0))
        .gap(px(12.0))
        .child(
            div()
                .debug_selector(|| "header-page-title".to_owned())
                .text_lg()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(to_gpui_rgb(palette.text_primary))
                .child(state.active_page.title()),
        );

    let pq_badge = div()
        .debug_selector(|| "header-pq-badge".to_owned())
        .flex_shrink_0()
        .child(status_badge(badge_label, badge_color));

    let alerts_pill = div()
        .id("header-alerts-pill")
        .role(Role::Button)
        .debug_selector(|| "header-alerts-pill".to_owned())
        .flex()
        .flex_shrink_0()
        .items_center()
        .px(px(10.0))
        .py(px(4.0))
        .rounded(px(4.0))
        .border_1()
        .border_color(to_gpui_rgb(alert_border))
        .bg(to_gpui_rgb(alert_bg))
        .text_color(to_gpui_rgb(alert_text))
        .text_xs()
        .font_weight(FontWeight::SEMIBOLD)
        .cursor_pointer()
        .hover(move |style| style.bg(to_gpui_rgb(palette.surface_hover)))
        .on_click(cx.listener(move |view, _event: &ClickEvent, _window, cx| {
            on_open_alerts(view, cx);
        }))
        .child(alert_pill_label(unack_count));

    let quick_jump = action_button("header-quick-jump", "Quick Jump")
        .flex_shrink_0()
        .debug_selector(|| "header-quick-jump".to_owned())
        .on_click(cx.listener(move |view, _event: &ClickEvent, _window, cx| {
            on_open_palette(view, cx);
        }));

    let right = div()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .justify_end()
        .gap(px(8.0))
        .child(pq_badge)
        .child(alerts_pill)
        .child(quick_jump);

    div()
        .debug_selector(|| "header-bar".to_owned())
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(12.0))
        .px(px(24.0))
        .py(px(12.0))
        .bg(to_gpui_rgb(palette.panel))
        .border_b_1()
        .border_color(to_gpui_rgb(palette.border))
        .child(left)
        .child(right)
}

pub(crate) fn render_toast_stack<V: 'static>(
    notifications: &NotificationState,
    cx: &Context<V>,
    on_event: fn(&mut V, NotificationUiEvent, &mut Context<V>),
) -> Div {
    let toasts = notifications.visible();
    if toasts.is_empty() {
        return div().hidden();
    }

    div()
        .debug_selector(|| "toast-stack".to_owned())
        .absolute()
        .bottom(px(16.0))
        .right(px(16.0))
        .flex()
        .flex_col()
        .w(px(360.0))
        .max_w(px(360.0))
        .gap(px(8.0))
        .children(
            toasts
                .iter()
                .map(|toast| render_toast_item(toast, cx, on_event)),
        )
}

fn render_toast_item<V: 'static>(
    toast: &ToastItem,
    cx: &Context<V>,
    on_event: fn(&mut V, NotificationUiEvent, &mut Context<V>),
) -> Div {
    let palette = DARK_PALETTE;
    let level_color = toast_level_color(toast.level);
    let toast_id = toast.id;
    let dismiss_id = SharedString::from(format!("toast-dismiss-{toast_id}"));

    div()
        .debug_selector(move || format!("toast-item-{toast_id}"))
        .flex()
        .flex_col()
        .gap(px(8.0))
        .p(px(12.0))
        .rounded(px(6.0))
        .border_1()
        .border_color(to_gpui_rgb(level_color))
        .bg(to_gpui_rgb(palette.panel))
        .shadow_lg()
        .occlude()
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .child(status_badge(toast.level.label(), level_color))
                .child(
                    action_button(dismiss_id, "Dismiss")
                        .debug_selector(move || format!("toast-dismiss-{toast_id}"))
                        .on_click(cx.listener(move |view, _event: &ClickEvent, _window, cx| {
                            on_event(view, NotificationUiEvent::DismissToast(toast_id), cx);
                        })),
                ),
        )
        .child(
            div()
                .text_sm()
                .text_color(to_gpui_rgb(palette.text_primary))
                .child(SharedString::from(toast.message.as_str())),
        )
}

fn transport_badge(state: &DesktopState) -> (&'static str, Rgb) {
    let palette = DARK_PALETTE;
    match state.connection {
        ConnectionState::Disconnected => ("Disconnected", palette.status_error),
        ConnectionState::Connecting | ConnectionState::Reconnecting { .. } => {
            ("Disconnected", palette.status_warn)
        }
        ConnectionState::Connected => {
            let posture = &state.admin.security_posture;
            if posture.pq_tls_enabled {
                let color = if posture.is_pq_compliant() {
                    palette.status_online
                } else {
                    palette.status_warn
                };
                return ("PQ TLS 1.3 · X25519MLKEM768", color); // gitleaks:allow
            }
            match hub_url_scheme_and_host(&state.settings.hub_url) {
                Some((scheme, host)) if scheme == "http" && is_loopback_host(&host) => {
                    ("Plain HTTP (Loopback)", palette.status_warn)
                }
                Some((scheme, _)) if scheme == "http" => ("Plain HTTP", palette.status_error),
                _ => ("TLS (PQ unverified)", palette.status_warn),
            }
        }
    }
}

fn hub_url_scheme_and_host(url: &str) -> Option<(String, String)> {
    let (raw_scheme, rest) = url.trim().split_once("://")?;
    let scheme = raw_scheme.to_ascii_lowercase();
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if authority.is_empty() || authority.contains('@') {
        return None;
    }
    let host = if let Some(after_open) = authority.strip_prefix('[') {
        let (ipv6, remainder) = after_open.split_once(']')?;
        if !remainder.is_empty() && !remainder.starts_with(':') {
            return None;
        }
        ipv6
    } else {
        authority.split_once(':').map_or(authority, |(h, _)| h)
    };
    Some((scheme, host.to_ascii_lowercase()))
}

fn is_loopback_host(host: &str) -> bool {
    host == "localhost" || host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

fn alert_pill_label(count: usize) -> String {
    if count == 1 {
        "1 Alert".to_owned()
    } else {
        format!("{count} Alerts")
    }
}

fn toast_level_color(level: ToastLevel) -> Rgb {
    let palette = DARK_PALETTE;
    match level {
        ToastLevel::Info => palette.accent,
        ToastLevel::Success => palette.status_online,
        ToastLevel::Warning => palette.status_warn,
        ToastLevel::Error => palette.status_error,
    }
}
