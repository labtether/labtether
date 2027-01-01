//! Status: a dot with a word, never a colour alone.

use gpui::{Div, ParentElement, SharedString, Styled, div, px};

use crate::color::solid;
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
