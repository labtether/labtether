//! Page views, shared shell chrome, and status/timestamp formatting for `DesktopShell`.

pub(crate) mod actions;
pub(crate) mod alerts;
pub(crate) mod audit_log;
pub(crate) mod command_palette;
pub(crate) mod containers;
pub(crate) mod dashboard;
pub(crate) mod devices;
pub(crate) mod files;
pub(crate) mod groups;
pub(crate) mod health;
pub(crate) mod logs;
pub(crate) mod modals;
pub(crate) mod remote_view;
pub(crate) mod schedules;
pub(crate) mod security;
pub(crate) mod services;
pub(crate) mod settings;
pub(crate) mod status_bar;
pub(crate) mod terminal;
pub(crate) mod topology;
pub(crate) mod users;
pub(crate) mod webhooks;

use gpui::{
    ClickEvent, Context, Div, ElementId, FontWeight, InteractiveElement, ParentElement,
    SharedString, Stateful, StatefulInteractiveElement, Styled, div, px,
};
use labtether_ui_kit::{DARK_PALETTE, Rgb, action_button, nav_button, status_badge, to_gpui_rgb};
use labtether_ui_state::{ConnectionState, DesktopState, Page, PaletteUiEvent};

use crate::DesktopShell;

pub(crate) fn page_nav_id(page: Page) -> &'static str {
    match page {
        Page::Dashboard => "nav-dashboard",
        Page::Devices => "nav-devices",
        Page::Topology => "nav-topology",
        Page::Services => "nav-services",
        Page::Containers => "nav-containers",
        Page::Terminal => "nav-terminal",
        Page::Files => "nav-files",
        Page::RemoteView => "nav-remote-view",
        Page::Logs => "nav-logs",
        Page::Alerts => "nav-alerts",
        Page::Actions => "nav-actions",
        Page::Webhooks => "nav-webhooks",
        Page::Schedules => "nav-schedules",
        Page::Groups => "nav-groups",
        Page::Health => "nav-health",
        Page::Users => "nav-users",
        Page::Security => "nav-security",
        Page::AuditLog => "nav-audit-log",
        Page::Settings => "nav-settings",
    }
}

/// Shortest a list and detail page gets before the whole page scrolls instead of its two panes.
const SPLIT_PAGE_MIN_HEIGHT: f32 = 560.0;

/// Scrolling area below the header. The id is per page, so a page does not open at the
/// scroll position of the page before it.
pub(crate) fn scroll_page(page: Page, view: Div) -> Stateful<Div> {
    div()
        .id(("page-body", page as usize))
        .flex()
        .flex_col()
        .flex_1()
        .min_h(px(0.0))
        .overflow_y_scroll()
        .child(view)
}

/// Page root for a list beside a detail panel. It fills the window height so that the list
/// and the panel scroll on their own and the panel stays in view.
pub(crate) fn split_page() -> Div {
    div()
        .flex()
        .flex_col()
        .flex_none()
        .h_full()
        .min_h(px(SPLIT_PAGE_MIN_HEIGHT))
        .gap(px(16.0))
}

/// The two panes of a [`split_page`]. Change an id when its content is replaced, such as
/// when another row is selected, to start that pane at the top again.
pub(crate) fn split_panes(
    list_id: impl Into<ElementId>,
    list: Div,
    detail_id: impl Into<ElementId>,
    detail: Div,
) -> Div {
    div()
        .flex()
        .flex_row()
        .flex_1()
        .min_h(px(0.0))
        .gap(px(16.0))
        .child(list.id(list_id).flex_1().min_w(px(0.0)).overflow_y_scroll())
        .child(detail.id(detail_id).flex_none().overflow_y_scroll())
}

/// Detail pane id for the selected item.
pub(crate) fn detail_pane_id(kind: &str, selected: Option<&str>) -> SharedString {
    SharedString::from(format!("{kind}-detail-{}", selected.unwrap_or_default()))
}

pub(crate) fn render_sidebar(state: &DesktopState, cx: &Context<DesktopShell>) -> Div {
    let palette = DARK_PALETTE;
    let status = connection_status_label(&state.connection);
    let status_color = connection_status_color(&state.connection);

    div()
        .flex()
        .flex_col()
        .flex_none()
        .w(px(210.0))
        .p(px(12.0))
        .gap(px(8.0))
        .bg(to_gpui_rgb(palette.panel))
        .border_r_1()
        .border_color(to_gpui_rgb(palette.border))
        .child(
            div()
                .id("sidebar-pages")
                .flex()
                .flex_col()
                .flex_1()
                .min_h(px(0.0))
                .overflow_y_scroll()
                .gap(px(2.0))
                .child(
                    div()
                        .px(px(10.0))
                        .py(px(4.0))
                        .text_base()
                        .font_weight(FontWeight::BOLD)
                        .text_color(to_gpui_rgb(palette.text_primary))
                        .child("LabTether"),
                )
                .children(Page::ALL.into_iter().map(|page| {
                    let id = page_nav_id(page);
                    nav_button(id, page.title(), page == state.active_page)
                        .debug_selector(move || id.to_owned())
                        .on_click(cx.listener(move |shell, _event: &ClickEvent, _window, cx| {
                            shell.select_page(page, cx);
                        }))
                })),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .flex_none()
                .gap(px(8.0))
                .px(px(4.0))
                .child(
                    action_button("open-command-palette", "Quick Jump")
                        .debug_selector(|| "open-command-palette".to_owned())
                        .on_click(cx.listener(|shell, _event: &ClickEvent, _window, cx| {
                            shell.handle_palette_event(PaletteUiEvent::Open, cx);
                        })),
                )
                .child(status_badge(status, status_color)),
        )
}

pub(crate) fn render_error_banner(message: &str, cx: &Context<DesktopShell>) -> Div {
    let palette = DARK_PALETTE;
    div()
        .flex()
        .flex_none()
        .flex_row()
        .items_center()
        .justify_between()
        .p(px(12.0))
        .gap(px(12.0))
        .rounded(px(6.0))
        .border_1()
        .border_color(to_gpui_rgb(palette.status_error))
        .bg(to_gpui_rgb(palette.panel))
        .child(
            div()
                .text_sm()
                .text_color(to_gpui_rgb(palette.status_error))
                .child(SharedString::from(message)),
        )
        .child(
            action_button("dismiss-error", "Dismiss")
                .debug_selector(|| "dismiss-error".to_owned())
                .on_click(cx.listener(|shell, _event: &ClickEvent, _window, cx| {
                    shell.dismiss_error(cx);
                })),
        )
}

pub(crate) fn connection_status_label(connection: &ConnectionState) -> String {
    match connection {
        ConnectionState::Disconnected => "Offline".to_owned(),
        ConnectionState::Connecting => "Connecting".to_owned(),
        ConnectionState::Connected => "Online".to_owned(),
        ConnectionState::Reconnecting { delay_secs, .. } => {
            format!("Reconnecting in {delay_secs}s")
        }
    }
}

pub(crate) fn connection_status_color(connection: &ConnectionState) -> Rgb {
    match connection {
        ConnectionState::Connected => DARK_PALETTE.status_online,
        ConnectionState::Connecting | ConnectionState::Reconnecting { .. } => {
            DARK_PALETTE.status_warn
        }
        ConnectionState::Disconnected => DARK_PALETTE.status_error,
    }
}

pub(crate) fn node_status_label(status: &str) -> &'static str {
    match status.trim().to_ascii_lowercase().as_str() {
        "online" | "healthy" => "Online",
        "degraded" | "warning" | "warn" => "Degraded",
        _ => "Offline",
    }
}

pub(crate) fn node_status_color(status: &str) -> Rgb {
    match status.trim().to_ascii_lowercase().as_str() {
        "online" | "healthy" => DARK_PALETTE.status_online,
        "degraded" | "warning" | "warn" => DARK_PALETTE.status_warn,
        _ => DARK_PALETTE.status_error,
    }
}

pub(crate) fn format_unix_timestamp(unix: i64) -> String {
    if unix <= 0 {
        return "Never".to_owned();
    }
    if unix > 253_402_300_799 {
        return format!("Unix {unix}");
    }
    let days = unix / 86_400;
    let secs = unix % 86_400;
    let hour = secs / 3_600;
    let minute = (secs % 3_600) / 60;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02} UTC")
}
