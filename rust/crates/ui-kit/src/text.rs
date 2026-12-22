//! The type scale. Each style sets size, line height, weight and colour together, so text
//! never falls back to GPUI's much taller default line height.

use gpui::{FontWeight, Styled, px};

use crate::color::solid;
use crate::tokens::theme;

#[cfg(target_os = "macos")]
const MONO_FONT: &str = "Menlo";
#[cfg(target_os = "windows")]
const MONO_FONT: &str = "Consolas";
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
const MONO_FONT: &str = "DejaVu Sans Mono";

fn style<T: Styled>(element: T, size: f32, line: f32, weight: FontWeight) -> T {
    element
        .text_size(px(size))
        .line_height(px(line))
        .font_weight(weight)
}

/// Text styles for any element that holds text.
pub trait TextStyles: Styled {
    /// The one title of a page. 24/32.
    fn text_title(self) -> Self {
        style(self, 24.0, 32.0, FontWeight::SEMIBOLD).text_color(solid(theme().text))
    }

    /// Dialog titles and the name at the top of a detail panel. 16/24.
    fn text_head(self) -> Self {
        style(self, 16.0, 24.0, FontWeight::SEMIBOLD).text_color(solid(theme().text))
    }

    /// Titles above a sheet. 14/20.
    fn text_section(self) -> Self {
        style(self, 14.0, 20.0, FontWeight::SEMIBOLD).text_color(solid(theme().text))
    }

    /// Names and the main text of a row. 14/20.
    fn text_name(self) -> Self {
        style(self, 14.0, 20.0, FontWeight::MEDIUM).text_color(solid(theme().text))
    }

    /// Running text and values. 14/20.
    fn text_body(self) -> Self {
        style(self, 14.0, 20.0, FontWeight::NORMAL).text_color(solid(theme().text))
    }

    /// Second lines, times and other quiet details. 13/18.
    fn text_meta(self) -> Self {
        style(self, 13.0, 18.0, FontWeight::NORMAL).text_color(solid(theme().text3))
    }

    /// Column headings, group headings and shortcut hints. 12/16.
    fn text_micro(self) -> Self {
        style(self, 12.0, 16.0, FontWeight::MEDIUM).text_color(solid(theme().text3))
    }

    /// Large numbers. 20/28.
    fn text_readout(self) -> Self {
        style(self, 20.0, 28.0, FontWeight::MEDIUM).text_color(solid(theme().text))
    }

    /// Paths, commands and terminal output. 12/18.
    fn text_mono(self) -> Self {
        style(self, 12.0, 18.0, FontWeight::NORMAL)
            .font_family(MONO_FONT)
            .text_color(solid(theme().text))
    }
}

impl<T: Styled> TextStyles for T {}
