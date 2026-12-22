//! Status: a dot with a word, never a colour alone.

use gpui::{
    Div, IntoElement, ParentElement, SharedString, Stateful, Styled, div, prelude::FluentBuilder,
    px,
};

use crate::buttons::named;
use crate::color::solid;
use crate::layout::sheet;
use crate::text::TextStyles;
use crate::tokens::{Rgb, theme};

/// What a status means. Colours follow from it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Ok,
    Warn,
    Bad,
    /// Stopped on purpose, not reported yet, or not a status at all.
    Neutral,
}

impl Tone {
    pub fn dot(self) -> Rgb {
        let theme = theme();
        match self {
            Self::Ok => theme.ok,
            Self::Warn => theme.warn,
            Self::Bad => theme.bad,
            Self::Neutral => theme.text3,
        }
    }

    pub fn word(self) -> Rgb {
        let theme = theme();
        match self {
            Self::Ok | Self::Neutral => theme.text2,
            Self::Warn => theme.warn_text,
            Self::Bad => theme.bad_text,
        }
    }
}

pub fn status_dot(tone: Tone) -> Div {
    div()
        .flex_none()
        .size(px(8.0))
        .rounded_full()
        .bg(solid(tone.dot()))
}

/// Dot and word, such as "Offline since 21:12".
pub fn status(tone: Tone, word: impl Into<SharedString>) -> Div {
    div()
        .flex()
        .flex_none()
        .flex_row()
        .items_center()
        .gap(px(8.0))
        .child(status_dot(tone))
        .child(
            div()
                .text_meta()
                .whitespace_nowrap()
                .text_color(solid(tone.word()))
                .child(word.into()),
        )
}

/// One sheet that holds [`stat_cell`]s side by side.
pub fn stat_row<E: IntoElement>(cells: impl IntoIterator<Item = E>) -> Div {
    let divider = || div().flex_none().w(px(1.0)).bg(solid(theme().divider));
    cells
        .into_iter()
        .enumerate()
        .fold(sheet().flex_row().gap(px(4.0)), |row, (index, cell)| {
            row.when(index > 0, |row| row.child(divider())).child(cell)
        })
}

/// A number and what it counts. It is coloured only when the count is above zero, so a page
/// without problems stays calm.
pub fn stat_cell(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    count: usize,
    tone: Tone,
) -> Stateful<Div> {
    named(id)
        .flex()
        .flex_col()
        .flex_1()
        .min_w(px(0.0))
        .px(px(12.0))
        .py(px(8.0))
        .rounded(px(8.0))
        .border_1()
        .border_color(gpui::transparent_black())
        .child(div().text_meta().truncate().child(label.into()))
        .child(
            div()
                .text_readout()
                .when(count > 0, |value| {
                    value.text_color(solid(value_color(tone)))
                })
                .child(count.to_string()),
        )
}

fn value_color(tone: Tone) -> Rgb {
    match tone {
        Tone::Ok | Tone::Neutral => theme().text,
        Tone::Warn => theme().warn_text,
        Tone::Bad => theme().bad_text,
    }
}
