//! Audit Log: who did what, by day.

use gpui::{
    Context, Div, IntoElement, ParentElement, StatefulInteractiveElement, Styled, div,
    prelude::FluentBuilder, px,
};
use labtether_ui_kit::{TextStyles, Tone, empty_state, list_row, segment, segments};
use labtether_ui_state::{AuditFilter, AuditLogItem, AuditOutcome};

use super::audit_words::{reason, sentence};
use super::long_list::{Row, different_rows};
use super::parts::{no_rows, on_click, row_dot, state_word};
use super::{PageView, Ui, recordings};
use crate::DesktopShell;

pub(super) fn render(ui: &Ui, cx: &Context<DesktopShell>) -> PageView {
    if recordings::are_on_screen(ui) {
        return recordings::render(ui, cx);
    }
    let admin = &ui.state.admin;
    let audit_row: Row = |ui, index, _| Some(entry_with_day(ui, index)?.into_any_element());
    let page = if admin.audit_logs.shown_count() == 0 {
        let empty = || {
            if admin.audit_logs.is_empty() {
                empty_state("Nothing recorded yet", "")
            } else {
                empty_state(
                    match admin.audit_logs.filter() {
                        AuditFilter::Failed => "Nothing failed",
                        AuditFilter::All | AuditFilter::Denied => "Nothing denied",
                    },
                    "",
                )
            }
        };
        PageView::new(no_rows(ui, empty, cx))
    } else {
        different_rows(ui, ui.audit_list, &admin.audit_logs, audit_row, cx)
    };
    if ui.state.closed_pages.contains(&ui.state.active_page) {
        return page;
    }
    let choices = AuditFilter::ALL.into_iter().map(|filter| {
        let id = format!("audit-filter-{}", filter.label().to_lowercase());
        segment(id, filter.label(), *admin.audit_logs.filter() == filter).on_click(on_click(
            cx,
            move |shell, _, cx| {
                shell.state.admin.audit_logs.set_filter(filter);
                cx.notify();
            },
        ))
    });
    let tabs = recordings::tabs(ui, cx).justify_between();
    page.toolbar(tabs.child(segments().children(choices)))
}

/// The entry, below the name of its day when it is the first of that day.
fn entry_with_day(ui: &Ui, index: usize) -> Option<Div> {
    let entries = &ui.state.admin.audit_logs;
    let entry = entries.shown_at(index)?;
    let day_of = |entry: &AuditLogItem| ui.clock.day(entry.timestamp_unix);
    let day = day_of(entry);
    let above = index
        .checked_sub(1)
        .and_then(|above| entries.shown_at(above));
    let is_first = above.map(day_of).as_ref() != Some(&day);
    Some(
        div()
            .flex()
            .flex_col()
            .when(is_first, |block| {
                let top = if index == 0 { 8.0 } else { 16.0 };
                block.child(
                    div()
                        .px(px(12.0))
                        .pt(px(top))
                        .pb(px(4.0))
                        .text_micro()
                        .child(day),
                )
            })
            .child(row(ui, entry)),
    )
}

fn row(ui: &Ui, entry: &AuditLogItem) -> impl IntoElement {
    // Only what did not go through gets a word. The Hub says nothing about most entries.
    let refused = match entry.outcome {
        Some(AuditOutcome::Denied) => Some("Denied"),
        Some(AuditOutcome::Failed) => Some("Failed"),
        Some(AuditOutcome::Allowed) | None => None,
    };
    let sentence = sentence(ui.state, entry);
    let reason = refused
        .and_then(|_| reason(entry))
        .filter(|reason| !sentence.contains(reason))
        .map(|reason| div().text_meta().child(reason.to_owned()));
    let time: Div = div()
        .flex_none()
        .w(px(44.0))
        .pt(px(1.0))
        .text_meta()
        .child(ui.clock.time_of_day(entry.timestamp_unix));
    let tone = match refused {
        Some(_) => Tone::Bad,
        None => Tone::Ok,
    };
    // Who did what to which device can be long, and its end matters.
    list_row(format!("audit-row-{}", entry.id))
        .items_start()
        .py(px(7.0))
        .child(div().pt(px(6.0)).child(row_dot(tone)))
        .child(time)
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .text_body()
                .child(sentence)
                .children(reason),
        )
        .children(refused.map(|word| state_word(Tone::Bad, word).pt(px(1.0))))
}
