//! Security view: Post-Quantum TLS posture summary, API Keys, and Enrollment Tokens.

use gpui::{
    ClickEvent, Context, Div, FontWeight, InteractiveElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, div, px,
};
use labtether_ui_kit::components::{key_value_row, page_title, section_card};
use labtether_ui_kit::{DARK_PALETTE, Rgb, action_button, status_badge, to_gpui_rgb};
use labtether_ui_state::{
    AdminUiEvent, AdminUiState, ApiKeyItem, EnrollmentTokenItem, SecurityPosture, UserRole,
};

use crate::views::format_unix_timestamp;

pub(crate) fn render<V: 'static>(
    state: &AdminUiState,
    cx: &Context<V>,
    on_event: fn(&mut V, AdminUiEvent, &mut Context<V>),
) -> Div {
    div()
        .flex()
        .flex_col()
        .flex_1()
        .gap(px(16.0))
        .child(page_title("Security"))
        .child(render_posture(&state.security_posture))
        .child(render_api_keys(&state.api_keys, cx, on_event))
        .child(render_enrollment_tokens(
            &state.enrollment_tokens,
            cx,
            on_event,
        ))
}

fn render_posture(posture: &SecurityPosture) -> Div {
    let palette = DARK_PALETTE;
    let (badge_label, badge_color) = if posture.is_pq_compliant() {
        ("Active", palette.status_online)
    } else if posture.pq_tls_enabled {
        ("Partial", palette.status_warn)
    } else {
        ("Disabled", palette.status_error)
    };
    let protocol = if posture.pq_tls_enabled {
        "TLS 1.3"
    } else {
        "Not enabled"
    };
    let strict_label = if posture.strict_pq_enforced {
        "Enforced"
    } else {
        "Not enforced"
    };

    section_card("Post-Quantum TLS")
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(12.0))
                .child(
                    div()
                        .text_xs()
                        .text_color(to_gpui_rgb(palette.text_secondary))
                        .child("Posture"),
                )
                .child(status_badge(badge_label, badge_color)),
        )
        .child(key_value_row("Protocol", protocol))
        .child(key_value_row("Strict Mode", strict_label))
        .child(key_value_row(
            "Key Exchange",
            reported_value(&posture.key_exchange_group),
        ))
        .child(key_value_row(
            "Data at Rest",
            reported_value(&posture.at_rest_cipher),
        ))
}

fn render_api_keys<V: 'static>(
    keys: &[ApiKeyItem],
    cx: &Context<V>,
    on_event: fn(&mut V, AdminUiEvent, &mut Context<V>),
) -> Div {
    let card = section_card("API Keys");
    if keys.is_empty() {
        return card.child(
            div()
                .text_sm()
                .text_color(to_gpui_rgb(DARK_PALETTE.text_secondary))
                .child("No API keys"),
        );
    }

    card.children(
        keys.iter()
            .enumerate()
            .map(|(idx, key)| render_api_key_row(idx, key, cx, on_event)),
    )
}

fn render_api_key_row<V: 'static>(
    idx: usize,
    key: &ApiKeyItem,
    cx: &Context<V>,
    on_event: fn(&mut V, AdminUiEvent, &mut Context<V>),
) -> Div {
    let palette = DARK_PALETTE;
    let status_color = if key.revoked {
        palette.text_secondary
    } else {
        palette.status_online
    };
    let meta = format!(
        "{} | Created {} | Last used {}",
        key.key_prefix,
        format_unix_timestamp(key.created_unix),
        format_unix_timestamp(key.last_used_unix)
    );

    let mut actions = div()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap(px(8.0))
        .child(status_badge(key.role.label(), role_color(key.role)))
        .child(status_badge(key.status_label(), status_color));

    if !key.revoked {
        let button_id = SharedString::from(format!("revoke-api-key-{idx}-{}", key.id));
        let selector_id = key.id.clone();
        let click_id = key.id.clone();
        actions = actions.child(
            action_button(button_id, "Revoke")
                .debug_selector(move || format!("revoke-api-key-{selector_id}"))
                .on_click(cx.listener(move |view, _event: &ClickEvent, _window, cx| {
                    on_event(
                        view,
                        AdminUiEvent::RevokeApiKey {
                            key_id: click_id.clone(),
                        },
                        cx,
                    );
                })),
        );
    }

    div()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .p(px(12.0))
        .gap(px(12.0))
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
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(to_gpui_rgb(palette.text_primary))
                        .child(SharedString::from(key.name.as_str())),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(to_gpui_rgb(palette.text_secondary))
                        .child(meta),
                ),
        )
        .child(actions)
}

fn render_enrollment_tokens<V: 'static>(
    tokens: &[EnrollmentTokenItem],
    cx: &Context<V>,
    on_event: fn(&mut V, AdminUiEvent, &mut Context<V>),
) -> Div {
    let card = section_card("Enrollment Tokens");
    if tokens.is_empty() {
        return card.child(
            div()
                .text_sm()
                .text_color(to_gpui_rgb(DARK_PALETTE.text_secondary))
                .child("No enrollment tokens"),
        );
    }

    card.children(
        tokens
            .iter()
            .enumerate()
            .map(|(idx, token)| render_enrollment_token_row(idx, token, cx, on_event)),
    )
}

fn render_enrollment_token_row<V: 'static>(
    idx: usize,
    token: &EnrollmentTokenItem,
    cx: &Context<V>,
    on_event: fn(&mut V, AdminUiEvent, &mut Context<V>),
) -> Div {
    let palette = DARK_PALETTE;
    let status_color = if token.revoked {
        palette.text_secondary
    } else {
        palette.status_online
    };
    let max_uses = match token.max_uses {
        Some(limit) => limit.to_string(),
        None => "unlimited".to_owned(),
    };
    let meta = format!(
        "{} | Uses {}/{} | Expires {}",
        token.token_prefix,
        token.uses,
        max_uses,
        format_unix_timestamp(token.expires_unix)
    );

    let mut actions = div()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap(px(8.0))
        .child(status_badge(token.status_label(), status_color));

    if !token.revoked {
        let button_id = SharedString::from(format!("revoke-enrollment-token-{idx}-{}", token.id));
        let selector_id = token.id.clone();
        let click_id = token.id.clone();
        actions = actions.child(
            action_button(button_id, "Revoke")
                .debug_selector(move || format!("revoke-enrollment-token-{selector_id}"))
                .on_click(cx.listener(move |view, _event: &ClickEvent, _window, cx| {
                    on_event(
                        view,
                        AdminUiEvent::RevokeEnrollmentToken {
                            token_id: click_id.clone(),
                        },
                        cx,
                    );
                })),
        );
    }

    div()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .p(px(12.0))
        .gap(px(12.0))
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
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(to_gpui_rgb(palette.text_primary))
                        .child(SharedString::from(token.label.as_str())),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(to_gpui_rgb(palette.text_secondary))
                        .child(meta),
                ),
        )
        .child(actions)
}

fn reported_value(value: &str) -> SharedString {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        SharedString::from("Not reported")
    } else {
        SharedString::from(trimmed)
    }
}

fn role_color(role: UserRole) -> Rgb {
    match role {
        UserRole::Admin => DARK_PALETTE.accent,
        UserRole::Operator => DARK_PALETTE.text_primary,
        UserRole::Viewer => DARK_PALETTE.text_secondary,
    }
}
