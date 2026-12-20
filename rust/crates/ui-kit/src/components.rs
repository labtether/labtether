//! Reusable WCAG AA GPUI 0.3.0 layout and filter components styled with `DARK_PALETTE`.

use gpui::{
    Div, ElementId, FontWeight, InteractiveElement, ParentElement, Role, SharedString, Stateful,
    StatefulInteractiveElement, Styled, div, px,
};

use crate::{DARK_PALETTE, to_gpui_rgb};

/// Standard top-level page heading.
pub fn page_title(title: impl Into<SharedString>) -> Div {
    let title: SharedString = title.into();
    div()
        .text_xl()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(to_gpui_rgb(DARK_PALETTE.text_primary))
        .child(title)
}

/// Bordered dark panel section with a heading, ready for `.child(...)` / `.children(...)`.
pub fn section_card(title: impl Into<SharedString>) -> Div {
    let palette = DARK_PALETTE;
    let title: SharedString = title.into();
    div()
        .flex()
        .flex_col()
        .p(px(16.0))
        .gap(px(12.0))
        .rounded(px(6.0))
        .border_1()
        .border_color(to_gpui_rgb(palette.border))
        .bg(to_gpui_rgb(palette.panel))
        .child(
            div()
                .text_base()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(to_gpui_rgb(palette.text_primary))
                .child(title),
        )
}

/// Plain empty-state panel using high-contrast secondary text on the dark panel surface.
pub fn empty_panel(message: impl Into<SharedString>) -> Div {
    let palette = DARK_PALETTE;
    let message: SharedString = message.into();
    div()
        .p(px(16.0))
        .rounded(px(6.0))
        .border_1()
        .border_color(to_gpui_rgb(palette.border))
        .bg(to_gpui_rgb(palette.panel))
        .text_sm()
        .text_color(to_gpui_rgb(palette.text_secondary))
        .child(message)
}

/// Toggleable filter pill styled with WCAG AA contrast, ready for `.on_click(...)`.
pub fn filter_pill(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    active: bool,
) -> Stateful<Div> {
    let palette = DARK_PALETTE;
    let label: SharedString = label.into();
    let (bg, border, text, hover_bg, weight) = if active {
        (
            palette.surface_selected,
            palette.accent,
            palette.text_primary,
            palette.surface_selected,
            FontWeight::SEMIBOLD,
        )
    } else {
        (
            palette.panel,
            palette.border,
            palette.text_secondary,
            palette.surface_hover,
            FontWeight::MEDIUM,
        )
    };

    div()
        .id(id)
        .role(Role::Button)
        .flex()
        .items_center()
        .px(px(10.0))
        .py(px(4.0))
        .rounded(px(4.0))
        .border_1()
        .border_color(to_gpui_rgb(border))
        .bg(to_gpui_rgb(bg))
        .text_color(to_gpui_rgb(text))
        .text_xs()
        .font_weight(weight)
        .cursor_pointer()
        .hover(move |style| style.bg(to_gpui_rgb(hover_bg)))
        .child(label)
}

/// Horizontal label/value row for posture summaries and detail cards.
pub fn key_value_row(label: impl Into<SharedString>, value: impl Into<SharedString>) -> Div {
    let palette = DARK_PALETTE;
    let label: SharedString = label.into();
    let value: SharedString = value.into();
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
                .child(label),
        )
        .child(
            div()
                .text_sm()
                .font_weight(FontWeight::MEDIUM)
                .text_color(to_gpui_rgb(palette.text_primary))
                .child(value),
        )
}
