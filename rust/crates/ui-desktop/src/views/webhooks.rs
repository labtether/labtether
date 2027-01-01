//! Webhooks. A webhook address often holds a secret, so the list shows only its host.

use gpui::{Context, IntoElement, ParentElement};
use labtether_client_core::record_edits::RecordKind as Kind;
use labtether_ui_kit::{empty_state, tall_row};
use labtether_ui_state::forms::records::{RecordKind, WebhookForm};
use labtether_ui_state::{HubAction, Target, WebhookItem, hub_address};

use super::parts::{ActionMenu, DOT, list_sheet, row_end};
use super::record_buttons::{edit_item, with_new_button};
use super::runs::{failure, named};
use super::words::event_words;
use super::{PageView, Ui};
use crate::DesktopShell;

pub(super) fn render(ui: &Ui, cx: &Context<DesktopShell>) -> PageView {
    let rows = ui
        .state
        .automation
        .webhooks
        .iter()
        .map(|webhook| row(ui, webhook, cx).into_any_element())
        .collect();
    let page = PageView::new(list_sheet(
        ui,
        rows,
        || empty_state("No webhooks yet", ""),
        cx,
    ));
    let new = || RecordKind::Webhook(WebhookForm::default());
    with_new_button(page, ui, Kind::Webhook, "New webhook", new, cx)
}

fn row(ui: &Ui, webhook: &WebhookItem, cx: &Context<DesktopShell>) -> impl IntoElement {
    let mut detail = vec![hub_address(&webhook.url).to_owned()];
    if !webhook.events.is_empty() {
        let events: Vec<_> = webhook
            .events
            .iter()
            .map(|event| event_words(event))
            .collect();
        detail.push(events.join(", "));
    }
    let delivery = webhook.last_delivery.as_ref();
    let failed = delivery.filter(|delivery| webhook.enabled && !delivery.ok);
    let why = failed.map(|delivery| {
        let host = hub_address(&webhook.url);
        let reasons = [delivery.error.as_deref(), Some(host)];
        failure(ui, Some(delivery.sent_unix), &reasons)
    });
    let state = match delivery {
        _ if !webhook.enabled => Some("Off".to_owned()),
        Some(delivery) if delivery.ok => {
            Some(format!("Sent {}", ui.clock.short(delivery.sent_unix)))
        }
        _ => None,
    };
    let id = &webhook.id;
    let target = Target::new(&**id, &*webhook.name);
    let url = webhook.url.clone();
    let menu = ActionMenu::new(ui, format!("webhook-menu-{id}"), &webhook.name, cx).item(
        "Copy URL",
        move |shell, _, cx| {
            shell.copy(url.clone(), "the URL", cx);
        },
    );
    let menu = edit_item(menu, ui, Kind::Webhook, id)
        .hub(HubAction::TestWebhook(target.clone()))
        .hub(HubAction::SetWebhookEnabled(
            target.clone(),
            !webhook.enabled,
        ))
        .hub(HubAction::DeleteWebhook(target));
    tall_row(format!("webhook-row-{id}"))
        .child(named(&webhook.name, detail.join(DOT), why))
        .children(state.map(row_end))
        .children(menu.build())
}
