//! Webhooks view: endpoints with enabled state, last delivery status, Toggle, and Send Test.

use gpui::{
    ClickEvent, Context, Div, FontWeight, InteractiveElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, div, px,
};
use labtether_ui_kit::{DARK_PALETTE, Rgb, action_button, status_badge, to_gpui_rgb};
use labtether_ui_state::{AutomationUiEvent, AutomationUiState, DeliveryStatus, WebhookItem};

pub(crate) fn render<V: 'static>(
    state: &AutomationUiState,
    cx: &Context<V>,
    on_event: fn(&mut V, AutomationUiEvent, &mut Context<V>),
) -> Div {
    let palette = DARK_PALETTE;
    let mut list = div().flex().flex_col().gap(px(8.0));

    if state.webhooks.is_empty() {
        list = list.child(
            div()
                .p(px(16.0))
                .rounded(px(6.0))
                .border_1()
                .border_color(to_gpui_rgb(palette.border))
                .bg(to_gpui_rgb(palette.panel))
                .text_sm()
                .text_color(to_gpui_rgb(palette.text_secondary))
                .child("No webhooks"),
        );
    } else {
        list = list.children(
            state
                .webhooks
                .iter()
                .enumerate()
                .map(|(idx, hook)| render_webhook_row(idx, hook, cx, on_event)),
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
                .child("Webhooks"),
        )
        .child(list)
}

fn render_webhook_row<V: 'static>(
    idx: usize,
    hook: &WebhookItem,
    cx: &Context<V>,
    on_event: fn(&mut V, AutomationUiEvent, &mut Context<V>),
) -> Div {
    let palette = DARK_PALETTE;
    let (enabled_label, enabled_color) = if hook.enabled {
        ("Enabled", palette.status_online)
    } else {
        ("Disabled", palette.text_secondary)
    };
    let delivery_meta = match hook.last_delivery_at.as_deref() {
        Some(ts) if !ts.trim().is_empty() => format!("Last delivery: {ts}"),
        _ => "Last delivery".to_owned(),
    };

    let toggle_click_id = hook.id.clone();
    let toggle_selector_id = hook.id.clone();
    let toggle_button_id = SharedString::from(format!("toggle-webhook-{idx}-{}", hook.id));

    let test_click_id = hook.id.clone();
    let test_selector_id = hook.id.clone();
    let test_button_id = SharedString::from(format!("test-webhook-{idx}-{}", hook.id));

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
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(8.0))
                        .child(
                            div()
                                .text_sm()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(to_gpui_rgb(palette.text_primary))
                                .child(SharedString::from(hook.name.as_str())),
                        )
                        .child(status_badge(enabled_label, enabled_color)),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(to_gpui_rgb(palette.text_secondary))
                        .child(SharedString::from(hook.url.as_str())),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(8.0))
                        .child(
                            div()
                                .text_xs()
                                .text_color(to_gpui_rgb(palette.text_secondary))
                                .child(delivery_meta),
                        )
                        .child(status_badge(
                            hook.last_delivery_status.label(),
                            delivery_status_color(hook.last_delivery_status),
                        )),
                ),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.0))
                .child(
                    action_button(toggle_button_id, "Toggle")
                        .debug_selector(move || format!("toggle-webhook-{toggle_selector_id}"))
                        .on_click(cx.listener(move |view, _event: &ClickEvent, _window, cx| {
                            on_event(
                                view,
                                AutomationUiEvent::ToggleWebhook {
                                    id: toggle_click_id.clone(),
                                },
                                cx,
                            );
                        })),
                )
                .child(
                    action_button(test_button_id, "Send Test")
                        .debug_selector(move || format!("test-webhook-{test_selector_id}"))
                        .on_click(cx.listener(move |view, _event: &ClickEvent, _window, cx| {
                            on_event(
                                view,
                                AutomationUiEvent::TestWebhook {
                                    id: test_click_id.clone(),
                                },
                                cx,
                            );
                        })),
                ),
        )
}

fn delivery_status_color(status: DeliveryStatus) -> Rgb {
    match status {
        DeliveryStatus::Delivered => DARK_PALETTE.status_online,
        DeliveryStatus::Queued => DARK_PALETTE.status_warn,
        DeliveryStatus::Failed => DARK_PALETTE.status_error,
        DeliveryStatus::Never => DARK_PALETTE.text_secondary,
    }
}
