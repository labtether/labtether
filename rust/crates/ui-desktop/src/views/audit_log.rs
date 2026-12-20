//! Audit Log view: outcome filter pills, hash-chain verification badge, and audit rows.

use gpui::{
    ClickEvent, Context, Div, FontWeight, InteractiveElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, div, px,
};
use labtether_ui_kit::components::{empty_panel, filter_pill, page_title};
use labtether_ui_kit::{DARK_PALETTE, status_badge, to_gpui_rgb};
use labtether_ui_state::{
    AdminUiEvent, AdminUiState, AuditLogItem, AuditOutcome, AuditOutcomeFilter,
};

use crate::views::format_unix_timestamp;

const HASH_DISPLAY_LEN: usize = 12;

pub(crate) fn render<V: 'static>(
    state: &AdminUiState,
    cx: &Context<V>,
    on_event: fn(&mut V, AdminUiEvent, &mut Context<V>),
) -> Div {
    let palette = DARK_PALETTE;
    let (chain_label, chain_color) = match state.audit_chain_verified {
        Some(true) => ("Chain verified", palette.status_online),
        Some(false) => ("Chain broken", palette.status_error),
        None => ("Chain unverified", palette.text_secondary),
    };

    let filters = div()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap(px(8.0))
        .children(AuditOutcomeFilter::ALL.into_iter().map(|filter| {
            filter_pill(
                filter.debug_id(),
                filter.label(),
                state.audit_filter == filter,
            )
            .debug_selector(move || filter.debug_id().to_owned())
            .on_click(cx.listener(move |view, _event: &ClickEvent, _window, cx| {
                on_event(view, AdminUiEvent::SetAuditFilter { filter }, cx);
            }))
        }));

    let entries = state.filtered_audit_logs();
    let mut list = div().flex().flex_col().gap(px(8.0));
    if entries.is_empty() {
        let message = if state.audit_logs.is_empty() {
            "No audit events"
        } else {
            "No matching audit events"
        };
        list = list.child(empty_panel(message));
    } else {
        list = list.children(entries.into_iter().map(render_audit_row));
    }

    div()
        .flex()
        .flex_col()
        .flex_1()
        .gap(px(16.0))
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(12.0))
                .child(page_title("Audit Log"))
                .child(status_badge(chain_label, chain_color)),
        )
        .child(filters)
        .child(list)
}

fn render_audit_row(entry: &AuditLogItem) -> Div {
    let palette = DARK_PALETTE;
    let outcome_color = match entry.outcome {
        AuditOutcome::Allowed => palette.status_online,
        AuditOutcome::Denied => palette.status_error,
    };

    let mut title_row = div()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap(px(8.0))
        .child(
            div()
                .text_sm()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(to_gpui_rgb(palette.text_primary))
                .child(SharedString::from(entry.action.as_str())),
        );
    if !entry.target.trim().is_empty() {
        title_row = title_row.child(
            div()
                .text_sm()
                .text_color(to_gpui_rgb(palette.text_secondary))
                .child(SharedString::from(entry.target.as_str())),
        );
    }

    let hash_short: String = entry
        .entry_hash
        .trim()
        .chars()
        .take(HASH_DISPLAY_LEN)
        .collect();
    let timestamp = format_unix_timestamp(entry.timestamp_unix);
    let meta = if hash_short.is_empty() {
        format!("{} | {timestamp}", entry.actor)
    } else {
        format!("{} | {timestamp} | {hash_short}", entry.actor)
    };

    div()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .p(px(12.0))
        .gap(px(12.0))
        .rounded(px(6.0))
        .border_1()
        .border_color(to_gpui_rgb(palette.border))
        .bg(to_gpui_rgb(palette.panel))
        .child(
            div().flex().flex_col().gap(px(4.0)).child(title_row).child(
                div()
                    .text_xs()
                    .text_color(to_gpui_rgb(palette.text_secondary))
                    .child(meta),
            ),
        )
        .child(status_badge(entry.outcome.label(), outcome_color))
}
