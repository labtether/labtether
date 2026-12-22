//! A filter where exactly one choice is on.

use gpui::{
    Div, FontWeight, InteractiveElement, ParentElement, Role, SharedString, Stateful,
    StatefulInteractiveElement, Styled, div, px, transparent_black,
};

use crate::buttons::{focus_ring, named};
use crate::color::solid;
use crate::text::TextStyles;
use crate::tokens::theme;

/// The groove that holds [`segment`]s.
pub fn segments() -> Div {
    div()
        .flex()
        .flex_none()
        .flex_row()
        .items_center()
        .gap(px(2.0))
        .h(px(32.0))
        .p(px(2.0))
        .rounded(px(8.0))
        .bg(solid(theme().track))
}

/// One choice, ready for `.on_click(...)`.
pub fn segment(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    active: bool,
) -> Stateful<Div> {
    let theme = theme();
    let label: SharedString = label.into();
    let (fill, text) = if active {
        (solid(theme.thumb), theme.text)
    } else {
        (transparent_black(), theme.text2)
    };
    named(id)
        .role(Role::RadioButton)
        .aria_label(label.clone())
        .aria_selected(active)
        .tab_index(0)
        .flex()
        .items_center()
        .h(px(28.0))
        .px(px(11.0))
        .rounded(px(6.0))
        .border_1()
        .border_color(transparent_black())
        .bg(fill)
        .text_meta()
        .font_weight(FontWeight::MEDIUM)
        .text_color(solid(text))
        .whitespace_nowrap()
        .cursor_pointer()
        .hover(move |style| style.text_color(solid(theme.text)))
        .focus_visible(focus_ring)
        .child(label)
}
