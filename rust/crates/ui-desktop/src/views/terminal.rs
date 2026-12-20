//! Terminal view: session picker, output viewport, and Clear / Reconnect controls.

use gpui::{
    ClickEvent, Context, Div, FontWeight, InteractiveElement, ParentElement, Role, SharedString,
    StatefulInteractiveElement, Styled, div, px,
};
use labtether_ui_kit::{DARK_PALETTE, Rgb, action_button, status_badge, to_gpui_rgb};
use labtether_ui_state::{AccessState, AccessUiEvent, TerminalSessionSummary};

pub(crate) fn render<V: 'static>(
    state: &AccessState,
    cx: &Context<V>,
    on_event: fn(&mut V, AccessUiEvent, &mut Context<V>),
) -> Div {
    let palette = DARK_PALETTE;
    let active_id = state.terminal.active_session_id.as_deref();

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
                .child("Terminal"),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.0))
                .child(
                    action_button("terminal-clear", "Clear")
                        .debug_selector(|| "terminal-clear".to_owned())
                        .on_click(cx.listener(move |view, _event: &ClickEvent, _window, cx| {
                            on_event(view, AccessUiEvent::ClearTerminal, cx);
                        })),
                )
                .child(
                    action_button("terminal-reconnect", "Reconnect")
                        .debug_selector(|| "terminal-reconnect".to_owned())
                        .on_click(cx.listener(move |view, _event: &ClickEvent, _window, cx| {
                            on_event(view, AccessUiEvent::ReconnectTerminal, cx);
                        })),
                ),
        );

    let session_picker = render_session_picker(&state.terminal.sessions, active_id, cx, on_event);
    let viewport = render_viewport(state);

    div()
        .flex()
        .flex_col()
        .flex_1()
        .gap(px(16.0))
        .child(header)
        .child(session_picker)
        .child(viewport)
}

fn render_session_picker<V: 'static>(
    sessions: &[TerminalSessionSummary],
    active_id: Option<&str>,
    cx: &Context<V>,
    on_event: fn(&mut V, AccessUiEvent, &mut Context<V>),
) -> Div {
    let palette = DARK_PALETTE;
    if sessions.is_empty() {
        return div()
            .p(px(12.0))
            .rounded(px(6.0))
            .border_1()
            .border_color(to_gpui_rgb(palette.border))
            .bg(to_gpui_rgb(palette.panel))
            .text_sm()
            .text_color(to_gpui_rgb(palette.text_secondary))
            .child("No terminal sessions");
    }

    div()
        .flex()
        .flex_row()
        .flex_wrap()
        .gap(px(8.0))
        .children(sessions.iter().enumerate().map(|(idx, session)| {
            let is_active = active_id == Some(session.session_id.as_str());
            let (bg, border, hover_bg) = if is_active {
                (
                    palette.surface_selected,
                    palette.accent,
                    palette.surface_selected,
                )
            } else {
                (palette.panel, palette.border, palette.surface_hover)
            };
            let click_id = session.session_id.clone();
            let selector_id = session.session_id.clone();
            let element_id =
                SharedString::from(format!("terminal-session-{idx}-{}", session.session_id));

            div()
                .id(element_id)
                .role(Role::Button)
                .debug_selector(move || format!("terminal-session-{selector_id}"))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(10.0))
                .px(px(12.0))
                .py(px(8.0))
                .rounded(px(6.0))
                .border_1()
                .border_color(to_gpui_rgb(border))
                .bg(to_gpui_rgb(bg))
                .cursor_pointer()
                .hover(move |style| style.bg(to_gpui_rgb(hover_bg)))
                .on_click(cx.listener(move |view, _event: &ClickEvent, _window, cx| {
                    on_event(
                        view,
                        AccessUiEvent::SelectTerminalSession(Some(click_id.clone())),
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
                                .child(SharedString::from(session.asset_name.as_str())),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(to_gpui_rgb(palette.text_secondary))
                                .child(SharedString::from(session.shell.as_str())),
                        ),
                )
                .child(status_badge(
                    session_status_label(&session.status),
                    session_status_color(&session.status),
                ))
        }))
}

fn render_viewport(state: &AccessState) -> Div {
    let palette = DARK_PALETTE;
    let active_header = match state.terminal.active_session() {
        Some(session) => format!("{} ({})", session.asset_name, session.shell),
        None => "No session selected".to_owned(),
    };

    let mut body = div()
        .flex()
        .flex_col()
        .flex_1()
        .p(px(12.0))
        .gap(px(2.0))
        .rounded(px(4.0))
        .border_1()
        .border_color(to_gpui_rgb(palette.border))
        .bg(to_gpui_rgb(palette.canvas));

    if state.terminal.lines().is_empty() {
        let empty = if state.terminal.active_session().is_some() {
            "No output"
        } else {
            "Select a session"
        };
        body = body.child(
            div()
                .text_sm()
                .text_color(to_gpui_rgb(palette.text_secondary))
                .child(empty),
        );
    } else {
        body = body.children(state.terminal.lines().iter().map(|line| {
            div()
                .text_xs()
                .text_color(to_gpui_rgb(palette.text_primary))
                .child(SharedString::from(line.as_str()))
        }));
    }

    div()
        .flex()
        .flex_col()
        .flex_1()
        .p(px(14.0))
        .gap(px(10.0))
        .rounded(px(6.0))
        .border_1()
        .border_color(to_gpui_rgb(palette.border))
        .bg(to_gpui_rgb(palette.panel))
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(to_gpui_rgb(palette.text_primary))
                        .child(active_header),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(to_gpui_rgb(palette.text_secondary))
                        .child(format!("{} lines", state.terminal.lines().len())),
                ),
        )
        .child(body)
}

fn session_status_label(status: &str) -> &'static str {
    match status.trim().to_ascii_lowercase().as_str() {
        "connected" | "online" | "active" => "Connected",
        "connecting" | "reconnecting" => "Connecting",
        _ => "Disconnected",
    }
}

fn session_status_color(status: &str) -> Rgb {
    match status.trim().to_ascii_lowercase().as_str() {
        "connected" | "online" | "active" => DARK_PALETTE.status_online,
        "connecting" | "reconnecting" => DARK_PALETTE.status_warn,
        _ => DARK_PALETTE.status_error,
    }
}
