//! What a row with a logo is made of, in every list that has them.

use gpui::{Div, IntoElement, ParentElement, SharedString, Styled, div, px};
use labtether_ui_kit::{Icon, Tone, icon_tile, service_logo, tile};

use super::Ui;
use super::device_rows::problem_words;
use super::parts::DOT;

/// Below this a page has no room for every column.
const NARROW: f32 = 760.0;

pub(in crate::views) fn is_narrow(ui: &Ui) -> bool {
    ui.page_width < NARROW
}

/// A tile with the logo that the first of `names` leads to, or with a line icon.
pub(in crate::views) fn logo_tile<'a>(
    names: impl IntoIterator<Item = &'a str>,
    other: Icon,
    size: f32,
    tone: Tone,
) -> Div {
    let logo_size = (size * 0.58).round();
    let mut names = names.into_iter();
    match names.find_map(|name| service_logo(name, logo_size)) {
        Some(logo) => tile(size, tone, logo),
        None => icon_tile(other, size, tone),
    }
}

/// The quiet line of a row: where something is, and behind it its state, which has a colour only
/// when it needs a person.
pub(in crate::views) fn place_and_state(
    place: impl IntoElement,
    tone: Tone,
    state: Option<impl Into<SharedString>>,
) -> Div {
    let line = div().flex().flex_row().min_w(px(0.0));
    let line = line.child(div().min_w(px(0.0)).truncate().child(place));
    match state {
        Some(state) => line.child(div().flex_none().child(DOT)).child(
            problem_words(tone)
                .flex_1()
                .min_w(px(0.0))
                .truncate()
                .child(state.into()),
        ),
        None => line,
    }
}
