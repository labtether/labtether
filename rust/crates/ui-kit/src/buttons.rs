//! Buttons and links. A page has at most one [`primary_button`].

use gpui::{
    Div, FontWeight, InteractiveElement, ParentElement, Role, SharedString, Stateful,
    StatefulInteractiveElement, StyleRefinement, Styled, div, px, transparent_black,
};

use crate::color::solid;
use crate::icons::{Icon, icon};
use crate::text::TextStyles;
use crate::tokens::theme;

/// How much a button asks for attention.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ButtonKind {
    /// The one main action.
    Primary,
    /// Every other action.
    Secondary,
    /// Cancel, clear and row actions that should not compete.
    Quiet,
    /// The button that carries out something that cannot be undone.
    Danger,
}

/// Shown on the element that the keyboard is on. The element needs a border.
pub fn focus_ring(style: StyleRefinement) -> StyleRefinement {
    style.border_color(solid(theme().accent))
}

/// An element whose id is also its name in tests.
pub(crate) fn named(id: impl Into<SharedString>) -> Stateful<Div> {
    let id: SharedString = id.into();
    div().id(id.clone()).debug_selector(move || id.to_string())
}

/// A button of any kind, ready for `.on_click(...)`.
pub fn button(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    kind: ButtonKind,
) -> Stateful<Div> {
    let theme = theme();
    let clear = transparent_black();
    let (fill, line, text, hover, press) = match kind {
        ButtonKind::Primary => (
            solid(theme.accent),
            clear,
            theme.on_accent,
            solid(theme.accent_hover),
            solid(theme.accent_press),
        ),
        ButtonKind::Danger => (
            solid(theme.bad_fill),
            clear,
            theme.on_accent,
            solid(theme.bad_fill).opacity(0.9),
            solid(theme.bad_fill).opacity(0.8),
        ),
        ButtonKind::Secondary => (
            clear,
            solid(theme.field_line),
            theme.text,
            solid(theme.hover),
            solid(theme.selected),
        ),
        ButtonKind::Quiet => (
            clear,
            clear,
            theme.text2,
            solid(theme.hover),
            solid(theme.selected),
        ),
    };
    let label: SharedString = label.into();
    named(id)
        .role(Role::Button)
        .aria_label(label.clone())
        .tab_index(0)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .h(px(32.0))
        .px(px(12.0))
        .rounded(px(8.0))
        .border_1()
        .border_color(line)
        .bg(fill)
        .text_body()
        .font_weight(FontWeight::MEDIUM)
        .text_color(solid(text))
        .whitespace_nowrap()
        .cursor_pointer()
        .hover(move |style| style.bg(hover))
        .active(move |style| style.bg(press))
        .focus_visible(focus_ring)
        .child(label)
}

pub fn primary_button(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
) -> Stateful<Div> {
    button(id, label, ButtonKind::Primary)
}

pub fn secondary_button(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
) -> Stateful<Div> {
    button(id, label, ButtonKind::Secondary)
}

pub fn quiet_button(id: impl Into<SharedString>, label: impl Into<SharedString>) -> Stateful<Div> {
    button(id, label, ButtonKind::Quiet)
}

pub fn danger_button(id: impl Into<SharedString>, label: impl Into<SharedString>) -> Stateful<Div> {
    button(id, label, ButtonKind::Danger)
}

/// The 28 px button used inside rows and detail panels.
pub fn small(button: Stateful<Div>) -> Stateful<Div> {
    button
        .h(px(28.0))
        .px(px(10.0))
        .rounded(px(6.0))
        .text_size(px(13.0))
}

/// A square button that shows only an icon. `label` is what a screen reader says.
pub fn icon_button(
    id: impl Into<SharedString>,
    shape: Icon,
    label: impl Into<SharedString>,
) -> Stateful<Div> {
    let theme = theme();
    named(id)
        .role(Role::Button)
        .aria_label(label)
        .tab_index(0)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(28.0))
        .rounded(px(6.0))
        .border_1()
        .border_color(transparent_black())
        .cursor_pointer()
        .hover(move |style| style.bg(solid(theme.hover)))
        .focus_visible(focus_ring)
        .child(icon(shape, 16.0, solid(theme.text2)))
}

/// Text that opens another page, such as a device name. It keeps the size and colour of the
/// text around it.
pub fn link(id: impl Into<SharedString>, label: impl Into<SharedString>) -> Stateful<Div> {
    quiet_link(id, label)
        .underline()
        .text_decoration_color(solid(theme().text3))
}

/// A [`link`] where a line under every one would be too much, as in the rows of a list. The line
/// shows under the pointer and with the keyboard.
pub fn quiet_link(id: impl Into<SharedString>, label: impl Into<SharedString>) -> Stateful<Div> {
    let label: SharedString = label.into();
    named(id)
        .role(Role::Link)
        .aria_label(label.clone())
        .tab_index(0)
        .min_w(px(0.0))
        .truncate()
        .cursor_pointer()
        .hover(|style| style.underline().text_decoration_color(solid(theme().text)))
        .focus_visible(|style| {
            style
                .underline()
                .text_decoration_color(solid(theme().accent))
        })
        .child(label)
}
