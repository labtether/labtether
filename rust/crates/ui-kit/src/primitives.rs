//! Composable GPUI 0.3.0 UI primitives styled with `DARK_PALETTE` WCAG AA tokens.

use gpui::{
    Div, ElementId, FontWeight, InteractiveElement, ParentElement, Role, SharedString, Stateful,
    StatefulInteractiveElement, Styled, div, px,
};

use crate::{DARK_PALETTE, Rgb, to_gpui_rgb};

/// Interactive sidebar navigation button ready for `.on_click(...)`.
pub fn nav_button(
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
            palette.panel,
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
        .px(px(12.0))
        .py(px(8.0))
        .rounded(px(6.0))
        .border_1()
        .border_color(to_gpui_rgb(border))
        .bg(to_gpui_rgb(bg))
        .text_color(to_gpui_rgb(text))
        .text_sm()
        .font_weight(weight)
        .cursor_pointer()
        .hover(move |style| style.bg(to_gpui_rgb(hover_bg)))
        .child(label)
}

/// Plain status pill with bordered high-contrast text on dark canvas background.
pub fn status_badge(label: impl Into<SharedString>, color: Rgb) -> Div {
    let label: SharedString = label.into();
    div()
        .flex()
        .items_center()
        .px(px(8.0))
        .py(px(2.0))
        .rounded(px(4.0))
        .border_1()
        .border_color(to_gpui_rgb(color))
        .bg(to_gpui_rgb(DARK_PALETTE.canvas))
        .text_color(to_gpui_rgb(color))
        .text_xs()
        .font_weight(FontWeight::SEMIBOLD)
        .child(label)
}

/// Plain metric panel cell displaying a label and a numeric or status value.
pub fn metric_cell(label: impl Into<SharedString>, value: impl Into<SharedString>) -> Div {
    let palette = DARK_PALETTE;
    let label: SharedString = label.into();
    let value: SharedString = value.into();
    div()
        .flex()
        .flex_col()
        .flex_1()
        .min_w(px(140.0))
        .p(px(16.0))
        .gap(px(6.0))
        .rounded(px(6.0))
        .border_1()
        .border_color(to_gpui_rgb(palette.border))
        .bg(to_gpui_rgb(palette.panel))
        .child(
            div()
                .text_xs()
                .text_color(to_gpui_rgb(palette.text_secondary))
                .child(label),
        )
        .child(
            div()
                .text_2xl()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(to_gpui_rgb(palette.text_primary))
                .child(value),
        )
}

/// Interactive button styled with WCAG AA contrast, ready for `.on_click(...)`.
pub fn action_button(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Stateful<Div> {
    let palette = DARK_PALETTE;
    let label: SharedString = label.into();
    div()
        .id(id)
        .role(Role::Button)
        .flex()
        .items_center()
        .justify_center()
        .px(px(12.0))
        .py(px(6.0))
        .rounded(px(6.0))
        .border_1()
        .border_color(to_gpui_rgb(palette.border))
        .bg(to_gpui_rgb(palette.surface_selected))
        .text_color(to_gpui_rgb(palette.text_primary))
        .text_sm()
        .font_weight(FontWeight::MEDIUM)
        .cursor_pointer()
        .hover(move |style| {
            style
                .bg(to_gpui_rgb(palette.surface_hover))
                .border_color(to_gpui_rgb(palette.accent))
        })
        .child(label)
}
