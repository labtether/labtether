//! Actions view: saved actions list with target scope, last run status, and Run control.

use gpui::{
    ClickEvent, Context, Div, FontWeight, InteractiveElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, div, px,
};
use labtether_ui_kit::{DARK_PALETTE, Rgb, action_button, status_badge, to_gpui_rgb};
use labtether_ui_state::{ActionItem, ActionRunStatus, AutomationUiEvent, AutomationUiState};

pub(crate) fn render<V: 'static>(
    state: &AutomationUiState,
    cx: &Context<V>,
    on_event: fn(&mut V, AutomationUiEvent, &mut Context<V>),
) -> Div {
    let palette = DARK_PALETTE;
    let mut list = div().flex().flex_col().gap(px(8.0));

    if state.actions.is_empty() {
        list = list.child(
            div()
                .p(px(16.0))
                .rounded(px(6.0))
                .border_1()
                .border_color(to_gpui_rgb(palette.border))
                .bg(to_gpui_rgb(palette.panel))
                .text_sm()
                .text_color(to_gpui_rgb(palette.text_secondary))
                .child("No actions"),
        );
    } else {
        list = list.children(
            state
                .actions
                .iter()
                .enumerate()
                .map(|(idx, action)| render_action_row(idx, action, cx, on_event)),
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
                .child("Actions"),
        )
        .child(list)
}

fn render_action_row<V: 'static>(
    idx: usize,
    action: &ActionItem,
    cx: &Context<V>,
    on_event: fn(&mut V, AutomationUiEvent, &mut Context<V>),
) -> Div {
    let palette = DARK_PALETTE;
    let meta = match action.last_run_at.as_deref() {
        Some(ts) if !ts.trim().is_empty() => {
            format!("{} | Last run: {ts}", action.target_scope)
        }
        _ => action.target_scope.clone(),
    };
    let click_id = action.id.clone();
    let selector_id = action.id.clone();
    let button_id = SharedString::from(format!("run-action-{idx}-{}", action.id));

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
                                .child(SharedString::from(action.name.as_str())),
                        )
                        .child(status_badge(
                            action.last_run_status.label(),
                            run_status_color(action.last_run_status),
                        )),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(to_gpui_rgb(palette.text_secondary))
                        .child(meta),
                ),
        )
        .child(
            action_button(button_id, "Run")
                .debug_selector(move || format!("run-action-{selector_id}"))
                .on_click(cx.listener(move |view, _event: &ClickEvent, _window, cx| {
                    on_event(
                        view,
                        AutomationUiEvent::RunAction {
                            id: click_id.clone(),
                        },
                        cx,
                    );
                })),
        )
}

fn run_status_color(status: ActionRunStatus) -> Rgb {
    match status {
        ActionRunStatus::Succeeded => DARK_PALETTE.status_online,
        ActionRunStatus::Queued => DARK_PALETTE.status_warn,
        ActionRunStatus::Running => DARK_PALETTE.accent,
        ActionRunStatus::Failed => DARK_PALETTE.status_error,
        ActionRunStatus::Never => DARK_PALETTE.text_secondary,
    }
}
