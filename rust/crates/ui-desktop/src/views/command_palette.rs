//! Command palette overlay modal for jumping to pages and devices.

use gpui::{
    ClickEvent, Context, Div, FontWeight, InteractiveElement, ParentElement, Role, SharedString,
    StatefulInteractiveElement, Styled, div, px, rgba,
};
use labtether_ui_kit::{DARK_PALETTE, action_button, to_gpui_rgb};
use labtether_ui_state::{CommandPaletteState, PaletteEntry, PaletteUiEvent};

pub(crate) fn render<V: 'static>(
    state: &CommandPaletteState,
    items: &[PaletteEntry],
    cx: &Context<V>,
    on_event: fn(&mut V, PaletteUiEvent, &mut Context<V>),
) -> Div {
    if !state.open {
        return div().hidden();
    }

    let palette = DARK_PALETTE;
    let backdrop = div()
        .id("palette-backdrop")
        .debug_selector(|| "palette-backdrop".to_owned())
        .absolute()
        .inset_0()
        .bg(rgba((palette.canvas.hex() << 8) | 0xcc))
        .occlude()
        .on_click(cx.listener(move |view, _event: &ClickEvent, _window, cx| {
            on_event(view, PaletteUiEvent::Close, cx);
        }));

    let modal = div()
        .id("command-palette")
        .role(Role::Dialog)
        .debug_selector(|| "command-palette".to_owned())
        .flex()
        .flex_col()
        .w_full()
        .max_w(px(560.0))
        .rounded(px(6.0))
        .border_1()
        .border_color(to_gpui_rgb(palette.border))
        .bg(to_gpui_rgb(palette.panel))
        .shadow_lg()
        .overflow_hidden()
        .occlude()
        .child(render_header(state, cx, on_event))
        .child(render_results(state, items, cx, on_event));

    div()
        .absolute()
        .inset_0()
        .flex()
        .flex_col()
        .items_center()
        .pt(px(80.0))
        .px(px(24.0))
        .child(backdrop)
        .child(modal)
}

fn render_header<V: 'static>(
    state: &CommandPaletteState,
    cx: &Context<V>,
    on_event: fn(&mut V, PaletteUiEvent, &mut Context<V>),
) -> Div {
    let palette = DARK_PALETTE;
    let trimmed = state.query.trim();
    let (query_text, query_color) = if trimmed.is_empty() {
        (
            SharedString::from("Type a page or device name"),
            palette.text_secondary,
        )
    } else {
        (
            SharedString::from(state.query.as_str()),
            palette.text_primary,
        )
    };

    div()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(12.0))
        .p(px(12.0))
        .border_b_1()
        .border_color(to_gpui_rgb(palette.border))
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w(px(0.0))
                .gap(px(6.0))
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(to_gpui_rgb(palette.text_primary))
                        .child("Jump to page or device"),
                )
                .child(
                    div()
                        .id("palette-query")
                        .debug_selector(|| "palette-query".to_owned())
                        .px(px(10.0))
                        .py(px(6.0))
                        .rounded(px(4.0))
                        .border_1()
                        .border_color(to_gpui_rgb(palette.border))
                        .bg(to_gpui_rgb(palette.canvas))
                        .text_sm()
                        .text_color(to_gpui_rgb(query_color))
                        .child(query_text),
                ),
        )
        .child(
            div().flex_shrink_0().child(
                action_button("palette-close", "Close")
                    .debug_selector(|| "palette-close".to_owned())
                    .on_click(cx.listener(move |view, _event: &ClickEvent, _window, cx| {
                        on_event(view, PaletteUiEvent::Close, cx);
                    })),
            ),
        )
}

fn render_results<V: 'static>(
    state: &CommandPaletteState,
    items: &[PaletteEntry],
    cx: &Context<V>,
    on_event: fn(&mut V, PaletteUiEvent, &mut Context<V>),
) -> Div {
    let palette = DARK_PALETTE;
    if items.is_empty() {
        return div()
            .p(px(16.0))
            .text_sm()
            .text_color(to_gpui_rgb(palette.text_secondary))
            .child("No matches");
    }

    let selected_index = state.selected_index.min(items.len() - 1);
    let list = div()
        .id("palette-results")
        .flex()
        .flex_col()
        .gap(px(4.0))
        .p(px(8.0))
        .max_h(px(360.0))
        .overflow_y_scroll()
        .children(
            items
                .iter()
                .enumerate()
                .map(|(idx, entry)| render_item(idx, entry, idx == selected_index, cx, on_event)),
        );

    div().flex().flex_col().child(list)
}

fn render_item<V: 'static>(
    idx: usize,
    entry: &PaletteEntry,
    selected: bool,
    cx: &Context<V>,
    on_event: fn(&mut V, PaletteUiEvent, &mut Context<V>),
) -> impl gpui::IntoElement {
    let palette = DARK_PALETTE;
    let (bg, border, hover_bg, weight) = if selected {
        (
            palette.surface_selected,
            palette.accent,
            palette.surface_selected,
            FontWeight::SEMIBOLD,
        )
    } else {
        (
            palette.panel,
            palette.panel,
            palette.surface_hover,
            FontWeight::MEDIUM,
        )
    };
    let row_id = SharedString::from(format!("palette-item-{idx}-{}", entry.id));
    let selector_id = entry.id.clone();
    let target = entry.target.clone();

    let mut text_col = div()
        .flex()
        .flex_col()
        .flex_1()
        .min_w(px(0.0))
        .gap(px(2.0))
        .child(
            div()
                .text_sm()
                .font_weight(weight)
                .text_color(to_gpui_rgb(palette.text_primary))
                .child(SharedString::from(entry.label.as_str())),
        );
    let detail = entry.detail.trim();
    if !detail.is_empty() {
        text_col = text_col.child(
            div()
                .text_xs()
                .text_color(to_gpui_rgb(palette.text_secondary))
                .child(SharedString::from(detail)),
        );
    }

    div()
        .id(row_id)
        .role(Role::Button)
        .debug_selector(move || format!("palette-item-{selector_id}"))
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(12.0))
        .px(px(10.0))
        .py(px(8.0))
        .rounded(px(4.0))
        .border_1()
        .border_color(to_gpui_rgb(border))
        .bg(to_gpui_rgb(bg))
        .cursor_pointer()
        .hover(move |style| style.bg(to_gpui_rgb(hover_bg)))
        .on_click(cx.listener(move |view, _event: &ClickEvent, _window, cx| {
            on_event(view, PaletteUiEvent::Select(target.clone()), cx);
        }))
        .child(text_col)
        .child(
            div()
                .flex_shrink_0()
                .text_xs()
                .text_color(to_gpui_rgb(palette.text_secondary))
                .child(SharedString::from(entry.category)),
        )
}
