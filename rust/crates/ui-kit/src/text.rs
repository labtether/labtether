//! The type scale. Each style sets size, line height, weight and colour together, so text
//! never falls back to GPUI's much taller default line height.

use gpui::{App, FontWeight, SharedString, Styled, px};

use crate::color::colors;

/// The family for commands, paths and terminals.
#[cfg(target_os = "macos")]
pub const MONO_FONT: &str = "Menlo";
/// The family for commands, paths and terminals.
#[cfg(target_os = "windows")]
pub const MONO_FONT: &str = "Consolas";
/// The family for commands, paths and terminals.
#[cfg(target_family = "wasm")]
pub const MONO_FONT: &str = "JetBrains Mono";
/// The family for commands, paths and terminals.
#[cfg(not(any(target_os = "macos", target_os = "windows", target_family = "wasm")))]
pub const MONO_FONT: &str = "DejaVu Sans Mono";

/// The family for all text but code: the one of the system. On macOS and Windows `.SystemUIFont`
/// resolves directly without blocking startup on a synchronous font-catalog query. On Linux, GPUI
/// asks for a font that few systems have and draws what it finds instead in a single weight;
/// [`resolve_ui_font`] resolves the real family name after first paint. A browser brings `Inter`.
pub fn ui_font(_cx: &App) -> SharedString {
    if cfg!(target_family = "wasm") {
        SharedString::new_static("Inter")
    } else {
        SharedString::new_static(".SystemUIFont")
    }
}

/// Resolves the system UI font family when the platform needs an explicit family name to render
/// multiple weights (Linux). Returns `None` on platforms where [`ui_font`] is already final.
#[cfg(not(any(target_os = "macos", target_os = "windows", target_family = "wasm")))]
pub fn resolve_ui_font(cx: &App) -> Option<SharedString> {
    let system = gpui::font(".SystemUIFont");
    let fonts = cx.text_system();
    let found = fonts.get_font_for_id(fonts.resolve_font(&system))?;
    (found.family != system.family).then_some(found.family)
}

#[cfg(any(target_os = "macos", target_os = "windows", target_family = "wasm"))]
pub fn resolve_ui_font(_cx: &App) -> Option<SharedString> {
    None
}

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
        style(self, 24.0, 32.0, FontWeight::SEMIBOLD).text_color(colors().text)
    }

    /// Dialog titles and the name at the top of a detail panel. 16/24.
    fn text_head(self) -> Self {
        style(self, 16.0, 24.0, FontWeight::SEMIBOLD).text_color(colors().text)
    }

    /// Titles above a sheet. 14/20.
    fn text_section(self) -> Self {
        style(self, 14.0, 20.0, FontWeight::SEMIBOLD).text_color(colors().text)
    }

    /// Names and the main text of a row. 14/20.
    fn text_name(self) -> Self {
        style(self, 14.0, 20.0, FontWeight::MEDIUM).text_color(colors().text)
    }

    /// Running text and values. 14/20.
    fn text_body(self) -> Self {
        style(self, 14.0, 20.0, FontWeight::NORMAL).text_color(colors().text)
    }

    /// Second lines, times and other quiet details. 13/18.
    fn text_meta(self) -> Self {
        style(self, 13.0, 18.0, FontWeight::NORMAL).text_color(colors().text3)
    }

    /// Column headings, group headings and shortcut hints. 12/16.
    fn text_micro(self) -> Self {
        style(self, 12.0, 16.0, FontWeight::MEDIUM).text_color(colors().text3)
    }

    /// Large numbers. 20/28.
    fn text_readout(self) -> Self {
        style(self, 20.0, 28.0, FontWeight::MEDIUM).text_color(colors().text)
    }

    /// Paths, commands and terminal output. 12/18.
    fn text_mono(self) -> Self {
        style(self, 12.0, 18.0, FontWeight::NORMAL)
            .font_family(MONO_FONT)
            .text_color(colors().text)
    }
}

impl<T: Styled> TextStyles for T {}
