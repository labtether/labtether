//! Security: how the person signs in, keys, tokens for new devices, and encryption.

use std::ops::Range;

use gpui::{Context, Div, IntoElement, ParentElement, SharedString, Styled, div, px, uniform_list};
use labtether_ui_kit::{
    ButtonKind, empty_state, key_value, note, secondary_button, section, section_title, sheet,
    small, tall_row, two_lines,
};
use labtether_ui_state::forms::{Form, KeyForm};
use labtether_ui_state::{
    ApiKeyItem, EnrollmentTokenItem, HubAction, SecurityPosture, Target, title_case,
};

use super::parts::{DOT, form_button, hub_button, no_rows, row_end};
use super::{PageView, Ui, sign_in_sections};
use crate::DesktopShell;

const VIRTUALIZE_AT: usize = 12;

pub(super) fn render(ui: &Ui, cx: &Context<DesktopShell>) -> PageView {
    let page = ui.state.active_page;
    if !ui.state.has_loaded(page) || ui.state.closed_pages.contains(&page) {
        return PageView::new(no_rows(ui, || empty_state("", ""), cx));
    }
    let admin = &ui.state.admin;
    PageView::new(
        div()
            .flex()
            .flex_col()
            .flex_none()
            .gap(px(28.0))
            .children(sign_in_sections::own(ui, cx))
            .children(ui.state.is_full_admin().then(|| {
                let new_key = form_button(
                    small(secondary_button("new-api-key", "New API key")),
                    || Form::ApiKey(KeyForm::default()),
                    cx,
                );
                section(
                    section_title("API keys").child(new_key),
                    api_keys_sheet(ui, admin.api_keys.len(), cx),
                )
            }))
            .children(ui.state.can("credentials:read").then(|| {
                section(
                    section_title("Enrollment tokens"),
                    tokens_sheet(ui, admin.enrollment_tokens.len(), cx),
                )
            }))
            .children(sign_in_sections::single_sign_on(ui, cx))
            .children(ui.state.can("security:read").then(|| {
                section(
                    section_title("Encryption"),
                    encryption(admin.security_posture.as_ref()),
                )
            })),
    )
}

fn api_keys_sheet(ui: &Ui, count: usize, cx: &Context<DesktopShell>) -> Div {
    if count == 0 {
        return sheet().child(note("No API keys yet"));
    }
    if count <= VIRTUALIZE_AT {
        return sheet().children(
            ui.state
                .admin
                .api_keys
                .iter()
                .map(|key| api_key(ui, key, cx)),
        );
    }
    let clock = ui.clock.clone();
    let mut list = uniform_list(
        "security-api-keys",
        count,
        cx.processor(move |shell, range: Range<usize>, _, cx| {
            let ui = shell.ui(&clock);
            range
                .map(|i| {
                    let row = ui
                        .state
                        .admin
                        .api_keys
                        .get(i)
                        .map(|key| api_key(&ui, key, cx));
                    div().w_full().children(row)
                })
                .collect::<Vec<_>>()
        }),
    )
    .w_full()
    .h(px(360.0));
    list.style().restrict_scroll_to_axis = Some(true);
    sheet().child(list)
}

fn tokens_sheet(ui: &Ui, count: usize, cx: &Context<DesktopShell>) -> Div {
    if count == 0 {
        return sheet().child(note("No enrollment tokens yet"));
    }
    if count <= VIRTUALIZE_AT {
        return sheet().children(
            ui.state
                .admin
                .enrollment_tokens
                .iter()
                .map(|token| enrollment_token(ui, token, cx)),
        );
    }
    let clock = ui.clock.clone();
    let mut list = uniform_list(
        "security-enrollment-tokens",
        count,
        cx.processor(move |shell, range: Range<usize>, _, cx| {
            let ui = shell.ui(&clock);
            range
                .map(|i| {
                    let row = ui
                        .state
                        .admin
                        .enrollment_tokens
                        .get(i)
                        .map(|token| enrollment_token(&ui, token, cx));
                    div().w_full().children(row)
                })
                .collect::<Vec<_>>()
        }),
    )
    .w_full()
    .h(px(360.0));
    list.style().restrict_scroll_to_axis = Some(true);
    sheet().child(list)
}

fn api_key(ui: &Ui, key: &ApiKeyItem, cx: &Context<DesktopShell>) -> impl IntoElement {
    let mut detail = vec![title_case(&key.role)];
    detail.extend(
        key.created_unix
            .map(|unix| format!("Created {}", ui.clock.short(unix))),
    );
    detail.push(match key.last_used_unix {
        Some(unix) => format!("Last used {}", ui.clock.short(unix)),
        None => "Never used".to_owned(),
    });
    // Last, because a row can be too narrow for all of them.
    if !key.scopes.iter().any(|scope| scope == "*") {
        detail.push(key.scopes.join(", "));
    }
    detail.retain(|words| !words.is_empty());
    let id = &key.id;
    let expired = key
        .expires_unix
        .is_some_and(|unix| unix <= ui.clock.now_unix());
    let state = match (key.revoked, key.expires_unix) {
        (true, _) => Some("Revoked".to_owned()),
        (false, Some(unix)) if expired => Some(format!("Expired {}", ui.clock.short(unix))),
        (false, Some(unix)) => Some(format!("Expires {}", ui.clock.short(unix))),
        (false, None) => None,
    };
    let revoke = (!key.revoked && !expired)
        .then(|| {
            hub_button(
                ui,
                format!("revoke-api-key-{id}"),
                HubAction::RevokeApiKey(Target::new(&**id, &*key.name)),
                ButtonKind::Secondary,
                cx,
            )
        })
        .flatten();
    tall_row(format!("api-key-row-{id}"))
        .child(two_lines(
            SharedString::from(key.name.clone()),
            detail.join(DOT),
        ))
        .children(state.map(row_end))
        .children(revoke)
}

fn enrollment_token(
    ui: &Ui,
    token: &EnrollmentTokenItem,
    cx: &Context<DesktopShell>,
) -> impl IntoElement {
    let id = &token.id;
    let short = |unix| ui.clock.short(unix);
    let detail = match (&token.used_by, token.used_unix) {
        (Some(device), Some(unix)) => format!("Used by {device} {}", short(unix)),
        (Some(device), None) => format!("Used by {device}"),
        (None, Some(unix)) => format!("Used {}", short(unix)),
        (None, None) => "Never used".to_owned(),
    };
    let is_open = token.is_open(ui.clock.now_unix());
    let was_used = token.used_by.is_some() || token.used_unix.is_some();
    let state = match (token.revoked, was_used) {
        (true, _) => Some("Revoked".to_owned()),
        // A token works once, so its time does not matter any more.
        (false, true) => None,
        (false, false) if is_open => Some(format!("Expires {}", short(token.expires_unix))),
        (false, false) => Some(format!("Expired {}", short(token.expires_unix))),
    };
    let revoke = is_open
        .then(|| {
            hub_button(
                ui,
                format!("revoke-token-{id}"),
                HubAction::RevokeEnrollmentToken(Target::new(&**id, &*token.label)),
                ButtonKind::Secondary,
                cx,
            )
        })
        .flatten();
    tall_row(format!("enrollment-token-row-{id}"))
        .child(two_lines(SharedString::from(token.label.clone()), detail))
        .children(state.map(row_end))
        .children(revoke)
}

fn encryption(posture: Option<&SecurityPosture>) -> Div {
    let Some(posture) = posture else {
        return sheet().child(note("Checking"));
    };
    let connection = encryption_words(posture);
    sheet().px(px(16.0)).py(px(10.0)).child(
        div()
            .flex()
            .flex_col()
            .child(key_value("Connection", connection))
            .children(
                filled(&posture.key_exchange_group)
                    .filter(|_| posture.pq_tls_enabled)
                    .map(|group| key_value("Key exchange", group.to_owned())),
            )
            .children(
                filled(&posture.at_rest_cipher)
                    .map(|cipher| key_value("Stored data", cipher.to_owned())),
            ),
    )
}

/// "Post-quantum TLS 1.3, required".
pub(super) fn encryption_words(posture: &SecurityPosture) -> &'static str {
    match (posture.pq_tls_enabled, posture.strict_pq_enforced) {
        (true, true) => "Post-quantum TLS 1.3, required",
        (true, false) => "Post-quantum TLS 1.3, optional",
        (false, _) => "No post-quantum TLS",
    }
}

fn filled(text: &str) -> Option<&str> {
    Some(text.trim()).filter(|text| !text.is_empty())
}
