//! Remote View: protocol badges (VNC/RDP/SPICE), target list, and Open Console / Disconnect controls.

use gpui::{
    ClickEvent, Context, Div, FontWeight, InteractiveElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, div, px,
};
use labtether_ui_kit::{DARK_PALETTE, Rgb, action_button, status_badge, to_gpui_rgb};
use labtether_ui_state::{AccessState, AccessUiEvent, RemoteProtocol, RemoteSessionSummary};

pub(crate) fn render<V: 'static>(
    state: &AccessState,
    cx: &Context<V>,
    on_event: fn(&mut V, AccessUiEvent, &mut Context<V>),
) -> Div {
    let palette = DARK_PALETTE;
    let active_panel = render_active_console(state.remote.active_session(), cx, on_event);

    let mut list = div().flex().flex_col().gap(px(8.0));
    if state.remote.sessions.is_empty() {
        list = list.child(
            div()
                .p(px(16.0))
                .rounded(px(6.0))
                .border_1()
                .border_color(to_gpui_rgb(palette.border))
                .bg(to_gpui_rgb(palette.panel))
                .text_sm()
                .text_color(to_gpui_rgb(palette.text_secondary))
                .child("No remote consoles"),
        );
    } else {
        list = list.children(
            state
                .remote
                .sessions
                .iter()
                .enumerate()
                .map(|(idx, session)| {
                    let is_active = state.remote.active_asset_id.as_deref()
                        == Some(session.asset_id.as_str())
                        && state.remote.active_protocol == Some(session.protocol);
                    render_session_row(idx, session, is_active, cx, on_event)
                }),
        );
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
                .child("Remote View"),
        )
        .child(active_panel)
        .child(list)
}

fn render_active_console<V: 'static>(
    active: Option<&RemoteSessionSummary>,
    cx: &Context<V>,
    on_event: fn(&mut V, AccessUiEvent, &mut Context<V>),
) -> Div {
    let palette = DARK_PALETTE;
    let Some(session) = active else {
        return div()
            .p(px(16.0))
            .rounded(px(6.0))
            .border_1()
            .border_color(to_gpui_rgb(palette.border))
            .bg(to_gpui_rgb(palette.panel))
            .text_sm()
            .text_color(to_gpui_rgb(palette.text_secondary))
            .child("No active console");
    };

    div()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .p(px(16.0))
        .gap(px(12.0))
        .rounded(px(6.0))
        .border_1()
        .border_color(to_gpui_rgb(palette.accent))
        .bg(to_gpui_rgb(palette.surface_selected))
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
                                .text_base()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(to_gpui_rgb(palette.text_primary))
                                .child(SharedString::from(session.asset_name.as_str())),
                        )
                        .child(status_badge(
                            session.protocol.label(),
                            protocol_color(session.protocol),
                        ))
                        .child(status_badge(
                            remote_status_label(&session.status),
                            remote_status_color(&session.status),
                        )),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(to_gpui_rgb(palette.text_secondary))
                        .child(SharedString::from(session.resolution.as_str())),
                ),
        )
        .child(
            action_button("remote-disconnect", "Disconnect")
                .debug_selector(|| "remote-disconnect".to_owned())
                .on_click(cx.listener(move |view, _event: &ClickEvent, _window, cx| {
                    on_event(view, AccessUiEvent::DisconnectRemoteConsole, cx);
                })),
        )
}

fn render_session_row<V: 'static>(
    idx: usize,
    session: &RemoteSessionSummary,
    is_active: bool,
    cx: &Context<V>,
    on_event: fn(&mut V, AccessUiEvent, &mut Context<V>),
) -> Div {
    let palette = DARK_PALETTE;
    let border = if is_active {
        palette.accent
    } else {
        palette.border
    };
    let proto_key = session.protocol.label().to_ascii_lowercase();
    let click_asset = session.asset_id.clone();
    let click_proto = session.protocol;
    let selector = format!("remote-open-{}-{proto_key}", session.asset_id);
    let button_id = SharedString::from(format!(
        "remote-open-{idx}-{}-{proto_key}",
        session.asset_id
    ));

    div()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .p(px(14.0))
        .gap(px(12.0))
        .rounded(px(6.0))
        .border_1()
        .border_color(to_gpui_rgb(border))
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
                                .child(SharedString::from(session.asset_name.as_str())),
                        )
                        .child(status_badge(
                            session.protocol.label(),
                            protocol_color(session.protocol),
                        ))
                        .child(status_badge(
                            remote_status_label(&session.status),
                            remote_status_color(&session.status),
                        )),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(to_gpui_rgb(palette.text_secondary))
                        .child(SharedString::from(session.resolution.as_str())),
                ),
        )
        .child(
            action_button(button_id, "Open Console")
                .debug_selector(move || selector.clone())
                .on_click(cx.listener(move |view, _event: &ClickEvent, _window, cx| {
                    on_event(
                        view,
                        AccessUiEvent::OpenRemoteConsole {
                            asset_id: click_asset.clone(),
                            protocol: click_proto,
                        },
                        cx,
                    );
                })),
        )
}

fn protocol_color(protocol: RemoteProtocol) -> Rgb {
    match protocol {
        RemoteProtocol::Vnc | RemoteProtocol::Rdp | RemoteProtocol::Spice => DARK_PALETTE.accent,
    }
}

fn remote_status_label(status: &str) -> &'static str {
    match status.trim().to_ascii_lowercase().as_str() {
        "connected" | "online" | "active" => "Connected",
        "connecting" | "reconnecting" => "Connecting",
        "ready" | "available" => "Ready",
        _ => "Offline",
    }
}

fn remote_status_color(status: &str) -> Rgb {
    match status.trim().to_ascii_lowercase().as_str() {
        "connected" | "online" | "active" => DARK_PALETTE.status_online,
        "connecting" | "reconnecting" | "ready" | "available" => DARK_PALETTE.status_warn,
        _ => DARK_PALETTE.status_error,
    }
}
