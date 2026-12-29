//! Turns the GPUI-free tokens into GPUI colours.

use std::sync::LazyLock;

use gpui::{Hsla, Rgba};

use crate::tokens::{DARK, LIGHT, Palette, Rgb, Tint, light_theme_in_use};

/// A token that GPUI can paint with.
pub trait Paint: Copy {
    fn paint(self) -> Hsla;
}

impl Paint for Rgb {
    #[inline]
    fn paint(self) -> Hsla {
        gpui::rgb(self.hex()).into()
    }
}

impl Paint for Tint {
    #[inline]
    fn paint(self) -> Hsla {
        let mut color: Rgba = gpui::rgb(self.color.hex());
        color.a = self.alpha;
        color.into()
    }
}

/// Paints a token. `solid(theme().text)` reads better inside long builder chains.
#[inline]
pub fn solid(token: impl Paint) -> Hsla {
    token.paint()
}

/// Pre-converted HSLA colours for hot-path UI kit elements so repeated renders skip RGB->HSL math.
#[derive(Clone, Copy)]
pub(crate) struct ThemeColors {
    pub text: Hsla,
    pub text3: Hsla,
    pub field_line: Hsla,
    pub chart: Hsla,
    pub chart_fill: Hsla,
    pub chart_grid: Hsla,
}

impl ThemeColors {
    fn from_palette(p: &Palette) -> Self {
        Self {
            text: p.text.paint(),
            text3: p.text3.paint(),
            field_line: p.field_line.paint(),
            chart: p.chart.paint(),
            chart_fill: p.chart_fill.paint(),
            chart_grid: p.chart_grid.paint(),
        }
    }
}

static DARK_COLORS: LazyLock<ThemeColors> = LazyLock::new(|| ThemeColors::from_palette(&DARK));
static LIGHT_COLORS: LazyLock<ThemeColors> = LazyLock::new(|| ThemeColors::from_palette(&LIGHT));

#[inline]
pub(crate) fn colors() -> &'static ThemeColors {
    if light_theme_in_use() {
        &LIGHT_COLORS
    } else {
        &DARK_COLORS
    }
}
