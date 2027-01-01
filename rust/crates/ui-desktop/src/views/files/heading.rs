//! The title of a page while something on it is open.

use gpui::{Div, IntoElement, ParentElement, SharedString, Styled, div, px};
use labtether_ui_kit::{Icon, TextStyles, Tone, icon, solid, theme};

use super::super::parts::state_word;

/// "Files > nas01", as on the page of a device: the way back, a picture, the name of what is
/// open, and a word about it.
pub(in crate::views) fn heading(
    back: impl IntoElement,
    picture: Option<Div>,
    name: impl Into<SharedString>,
    state: Option<(Tone, String)>,
) -> Div {
    let (tone, words) = state.unwrap_or((Tone::Neutral, String::new()));
    div()
        .flex()
        .flex_none()
        .flex_row()
        .items_center()
        .gap(px(8.0))
        .min_h(px(32.0))
        .child(
            div()
                .flex_none()
                .text_title()
                .text_color(solid(theme().text3))
                .child(back),
        )
        .child(icon(Icon::Right, 16.0, solid(theme().text3)))
        .children(picture.map(|picture| picture.mx(px(2.0))))
        .child(
            div()
                .min_w(px(0.0))
                .text_title()
                .truncate()
                .child(name.into()),
        )
        .child(
            state_word(tone, words)
                .pl(px(4.0))
                .flex_1()
                .min_w(px(0.0))
                .truncate(),
        )
}
