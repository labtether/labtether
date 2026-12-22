//! Dialogs and toasts.

use gpui::{
    BoxShadow, Div, FontWeight, InteractiveElement, IntoElement, ParentElement, SharedString,
    Styled, black, div, px,
};

use crate::color::solid;
use crate::status::{Tone, status_dot};
use crate::text::TextStyles;
use crate::tokens::theme;

/// The drop shadow under menus, dialogs and toasts.
pub(crate) fn lift() -> Vec<BoxShadow> {
    vec![BoxShadow::new(px(0.0), px(12.0), black().opacity(0.35)).blur_radius(px(32.0))]
}

/// Dims the window and centres a dialog in it. Clicks do not reach the page below.
pub fn scrim() -> Div {
    div()
        .absolute()
        .inset_0()
        .flex()
        .items_center()
        .justify_center()
        .p(px(24.0))
        .bg(solid(theme().scrim))
        .occlude()
}

/// The panel of a dialog. Give the title as a question that names the target, such as
/// "Restart nas01?".
pub fn dialog(title: impl Into<SharedString>) -> Div {
    let theme = theme();
    div()
        .flex()
        .flex_col()
        .w(px(440.0))
        .max_w_full()
        .p(px(24.0))
        .gap(px(16.0))
        .rounded(px(12.0))
        .border_1()
        .border_color(solid(theme.ring))
        .bg(solid(theme.popover))
        .shadow(lift())
        .occlude()
        .child(div().text_head().child(title.into()))
}

/// The buttons at the end of a dialog: Cancel first, then the action.
pub fn dialog_footer() -> Div {
    div()
        .flex()
        .flex_row()
        .items_center()
        .justify_end()
        .gap(px(8.0))
        .pt(px(4.0))
}

/// A label above a field.
pub fn field_label(label: impl Into<SharedString>, field: impl IntoElement) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(6.0))
        .child(
            div()
                .text_meta()
                .font_weight(FontWeight::MEDIUM)
                .text_color(solid(theme().text2))
                .child(label.into()),
        )
        .child(field)
}

/// A message in the corner of the window. `close` is its close button.
pub fn toast(tone: Tone, message: impl Into<SharedString>, close: impl IntoElement) -> Div {
    let theme = theme();
    div()
        .flex()
        .flex_row()
        .items_start()
        .gap(px(12.0))
        .py(px(10.0))
        .pl(px(16.0))
        .pr(px(10.0))
        .rounded(px(12.0))
        .border_1()
        .border_color(solid(theme.ring))
        .bg(solid(theme.popover))
        .shadow(lift())
        .occlude()
        .child(div().pt(px(10.0)).child(status_dot(tone)))
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .py(px(4.0))
                .text_body()
                .child(message.into()),
        )
        .child(close)
}
