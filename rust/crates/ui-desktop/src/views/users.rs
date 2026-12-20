//! Users view: user accounts with role badges, status badges, and Enable/Disable controls.

use gpui::{
    ClickEvent, Context, Div, FontWeight, InteractiveElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, div, px,
};
use labtether_ui_kit::components::{empty_panel, page_title};
use labtether_ui_kit::{DARK_PALETTE, Rgb, action_button, metric_cell, status_badge, to_gpui_rgb};
use labtether_ui_state::{AdminUiEvent, AdminUiState, UserItem, UserRole};

use crate::views::format_unix_timestamp;

pub(crate) fn render<V: 'static>(
    state: &AdminUiState,
    cx: &Context<V>,
    on_event: fn(&mut V, AdminUiEvent, &mut Context<V>),
) -> Div {
    let mut list = div().flex().flex_col().gap(px(8.0));
    if state.users.is_empty() {
        list = list.child(empty_panel("No users"));
    } else {
        list = list.children(
            state
                .users
                .iter()
                .enumerate()
                .map(|(idx, user)| render_user_row(idx, user, cx, on_event)),
        );
    }

    div()
        .flex()
        .flex_col()
        .flex_1()
        .gap(px(16.0))
        .child(page_title("Users"))
        .child(
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .gap(px(12.0))
                .child(metric_cell("Active", state.active_user_count().to_string()))
                .child(metric_cell(
                    "Disabled",
                    state.disabled_user_count().to_string(),
                )),
        )
        .child(list)
}

fn render_user_row<V: 'static>(
    idx: usize,
    user: &UserItem,
    cx: &Context<V>,
    on_event: fn(&mut V, AdminUiEvent, &mut Context<V>),
) -> Div {
    let palette = DARK_PALETTE;
    let status_color = if user.disabled {
        palette.text_secondary
    } else {
        palette.status_online
    };
    let toggle_label = if user.disabled { "Enable" } else { "Disable" };
    let button_id = SharedString::from(format!("toggle-user-{idx}-{}", user.id));
    let selector_id = user.id.clone();
    let click_id = user.id.clone();
    let meta = format!("Last login {}", format_unix_timestamp(user.last_login_unix));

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
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(to_gpui_rgb(palette.text_primary))
                        .child(SharedString::from(user.username.as_str())),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(to_gpui_rgb(palette.text_secondary))
                        .child(SharedString::from(user.email.as_str())),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(to_gpui_rgb(palette.text_secondary))
                        .child(meta),
                ),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap(px(8.0))
                .child(status_badge(user.role.label(), role_color(user.role)))
                .child(status_badge(user.status_label(), status_color))
                .child(
                    action_button(button_id, toggle_label)
                        .debug_selector(move || format!("toggle-user-{selector_id}"))
                        .on_click(cx.listener(move |view, _event: &ClickEvent, _window, cx| {
                            on_event(
                                view,
                                AdminUiEvent::ToggleUserDisabled {
                                    user_id: click_id.clone(),
                                },
                                cx,
                            );
                        })),
                ),
        )
}

fn role_color(role: UserRole) -> Rgb {
    match role {
        UserRole::Admin => DARK_PALETTE.accent,
        UserRole::Operator => DARK_PALETTE.text_primary,
        UserRole::Viewer => DARK_PALETTE.text_secondary,
    }
}
