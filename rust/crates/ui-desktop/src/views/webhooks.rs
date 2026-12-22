//! Webhooks. A webhook address often holds a secret, so the list shows only its host.

use gpui::{ClipboardItem, Context, IntoElement, ParentElement, SharedString};
use labtether_ui_kit::{RowMenu, empty_state, tall_row, two_lines};
use labtether_ui_state::{HubAction, Target, ToastLevel, WebhookItem, hub_address};

use super::parts::{DOT, hub_menu, list_sheet, row_end};
use super::words::event_words;
use super::{PageView, Ui};
use crate::DesktopShell;

pub(super) fn render(ui: &Ui, cx: &Context<DesktopShell>) -> PageView {
    let rows = ui
        .state
        .automation
        .webhooks
        .iter()
        .map(|webhook| row(webhook, cx).into_any_element())
        .collect();
    PageView::new(list_sheet(
        ui,
        rows,
        || empty_state("No webhooks yet", ""),
        cx,
    ))
}

fn row(webhook: &WebhookItem, cx: &Context<DesktopShell>) -> impl IntoElement {
    let mut detail = vec![hub_address(&webhook.url).to_owned()];
    if !webhook.events.is_empty() {
        let events: Vec<_> = webhook
            .events
            .iter()
            .map(|event| event_words(event))
            .collect();
        detail.push(events.join(", "));
    }
    let id = &webhook.id;
    let target = Target::new(&**id, &*webhook.name);
    let menu_id = format!("webhook-menu-{id}");
    let menu = hub_menu(
        menu_id.clone(),
        &webhook.name,
        [
            HubAction::TestWebhook(target.clone()),
            HubAction::SetWebhookEnabled(target, !webhook.enabled),
        ],
        cx,
    )
    .unwrap_or_else(|| RowMenu::new(menu_id, format!("Actions for {}", webhook.name)));
    let (url, shell) = (webhook.url.clone(), cx.weak_entity());
    let menu = menu.item(format!("webhook-copy-{id}"), "Copy URL", move |_, cx| {
        cx.write_to_clipboard(ClipboardItem::new_string(url.clone()));
        let _ = shell.update(cx, |shell, cx| {
            shell.notify_person(ToastLevel::Info, "Copied the URL.", cx);
        });
    });
    tall_row(format!("webhook-row-{id}"))
        .child(two_lines(
            SharedString::from(webhook.name.clone()),
            detail.join(DOT),
        ))
        .children((!webhook.enabled).then(|| row_end("Off")))
        .child(menu)
}
