//! Colour tokens for the dark and the light theme, free of GPUI.
//!
//! Every view reads colours through [`theme`]. Nothing else in the app names a palette, so
//! changing the theme changes every page.

use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rgb {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl Rgb {
    pub const fn new(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b }
    }

    pub const fn from_hex(hex: u32) -> Self {
        Self::new((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
    }

    pub const fn hex(self) -> u32 {
        ((self.r as u32) << 16) | ((self.g as u32) << 8) | (self.b as u32)
    }

    pub fn relative_luminance(self) -> f64 {
        fn channel(v: u8) -> f64 {
            let s = f64::from(v) / 255.0;
            if s <= 0.03928 {
                s / 12.92
            } else {
                ((s + 0.055) / 1.055).powf(2.4)
            }
        }
        0.2126 * channel(self.r) + 0.7152 * channel(self.g) + 0.0722 * channel(self.b)
    }

    pub fn contrast_ratio(self, other: Self) -> f64 {
        let l1 = self.relative_luminance();
        let l2 = other.relative_luminance();
        let (hi, lo) = if l1 >= l2 { (l1, l2) } else { (l2, l1) };
        (hi + 0.05) / (lo + 0.05)
    }
}

/// A see-through colour that is laid over whatever is below it, such as a hovered row.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Tint {
    pub color: Rgb,
    pub alpha: f32,
}

impl Tint {
    pub const fn new(color: Rgb, alpha: f32) -> Self {
        Self { color, alpha }
    }

    /// The solid colour a person sees when this tint covers `below`.
    pub fn over(self, below: Rgb) -> Rgb {
        let mix = |top: u8, under: u8| {
            (f32::from(top) * self.alpha + f32::from(under) * (1.0 - self.alpha)).round() as u8
        };
        Rgb::new(
            mix(self.color.r, below.r),
            mix(self.color.g, below.g),
            mix(self.color.b, below.b),
        )
    }
}

/// Colour roles. Pick by role, not by how a colour looks.
#[derive(Debug, Clone, Copy)]
pub struct Palette {
    /// Window background behind the sheets.
    pub canvas: Rgb,
    /// Sheets, the sidebar and other raised areas.
    pub surface: Rgb,
    /// Menus, dialogs and toasts.
    pub popover: Rgb,
    /// Text fields and terminal output.
    pub sunk: Rgb,
    pub hover: Tint,
    pub selected: Tint,
    pub divider: Tint,
    /// Outline of a sheet, dialog, menu or toast.
    pub ring: Tint,
    /// Outline of a field or a button.
    pub field_line: Rgb,
    /// Groove behind a segmented filter.
    pub track: Tint,
    /// The chosen part of a segmented filter.
    pub thumb: Rgb,
    /// Behind a dialog.
    pub scrim: Tint,
    pub text: Rgb,
    pub text2: Rgb,
    pub text3: Rgb,
    /// The one filled action on a page, focus and text selection.
    pub accent: Rgb,
    pub accent_hover: Rgb,
    pub accent_press: Rgb,
    /// Text on `accent` and `bad_fill`.
    pub on_accent: Rgb,
    /// Status dots.
    pub ok: Rgb,
    pub warn: Rgb,
    pub bad: Rgb,
    /// Status words.
    pub warn_text: Rgb,
    pub bad_text: Rgb,
    /// The button that carries out something that cannot be undone.
    pub bad_fill: Rgb,
    /// The one hue of a chart, which is never a status.
    pub chart: Rgb,
    /// Below the line of a chart.
    pub chart_fill: Tint,
    pub chart_grid: Tint,
}

/// A QR code is black on white in both themes, because cameras expect that.
pub const QR_LIGHT: Rgb = WHITE;
pub const QR_DARK: Rgb = BLACK;

const WHITE: Rgb = Rgb::from_hex(0xFFFFFF);
const INK: Rgb = Rgb::from_hex(0x0F0F14);
const BLACK: Rgb = Rgb::from_hex(0x000000);
const CHART_DARK: Rgb = Rgb::from_hex(0x8F97F7);
const CHART_LIGHT: Rgb = Rgb::from_hex(0x5A63D8);

pub const DARK: Palette = Palette {
    canvas: Rgb::from_hex(0x0A0A0C),
    surface: Rgb::from_hex(0x131316),
    popover: Rgb::from_hex(0x1A1A1E),
    sunk: Rgb::from_hex(0x0E0E11),
    hover: Tint::new(WHITE, 0.045),
    selected: Tint::new(WHITE, 0.075),
    divider: Tint::new(WHITE, 0.07),
    ring: Tint::new(WHITE, 0.06),
    field_line: Rgb::from_hex(0x2A2A30),
    track: Tint::new(WHITE, 0.08),
    thumb: Rgb::from_hex(0x38383F),
    scrim: Tint::new(BLACK, 0.5),
    text: Rgb::from_hex(0xEDEDEF),
    text2: Rgb::from_hex(0xA1A1AA),
    text3: Rgb::from_hex(0x8B8B94),
    accent: Rgb::from_hex(0xD6006F),
    accent_hover: Rgb::from_hex(0xE5007F),
    accent_press: Rgb::from_hex(0xC00063),
    on_accent: WHITE,
    ok: Rgb::from_hex(0x3DBE7E),
    warn: Rgb::from_hex(0xE3A23C),
    bad: Rgb::from_hex(0xEE5A5F),
    warn_text: Rgb::from_hex(0xE9AC55),
    bad_text: Rgb::from_hex(0xF4787D),
    bad_fill: Rgb::from_hex(0xC8353B),
    chart: CHART_DARK,
    chart_fill: Tint::new(CHART_DARK, 0.10),
    chart_grid: Tint::new(WHITE, 0.08),
};

pub const LIGHT: Palette = Palette {
    canvas: Rgb::from_hex(0xF6F6F7),
    surface: WHITE,
    popover: WHITE,
    sunk: Rgb::from_hex(0xF4F4F5),
    hover: Tint::new(INK, 0.04),
    selected: Tint::new(INK, 0.065),
    divider: Tint::new(INK, 0.07),
    ring: Tint::new(INK, 0.08),
    field_line: Rgb::from_hex(0xE4E4E8),
    track: Tint::new(INK, 0.07),
    thumb: WHITE,
    scrim: Tint::new(Rgb::from_hex(0x0A0A0C), 0.32),
    text: Rgb::from_hex(0x18181B),
    text2: Rgb::from_hex(0x52525B),
    text3: Rgb::from_hex(0x686871),
    accent: Rgb::from_hex(0xE0007A),
    accent_hover: Rgb::from_hex(0xC8006D),
    accent_press: Rgb::from_hex(0xB30061),
    on_accent: WHITE,
    ok: Rgb::from_hex(0x1A9F55),
    warn: Rgb::from_hex(0xC27A0E),
    bad: Rgb::from_hex(0xDC3030),
    warn_text: Rgb::from_hex(0x9E5306),
    bad_text: Rgb::from_hex(0xC42424),
    bad_fill: Rgb::from_hex(0xD42F2F),
    chart: CHART_LIGHT,
    chart_fill: Tint::new(CHART_LIGHT, 0.08),
    chart_grid: Tint::new(INK, 0.08),
};

static LIGHT_THEME: AtomicBool = AtomicBool::new(false);

#[inline]
pub(crate) fn light_theme_in_use() -> bool {
    LIGHT_THEME.load(Ordering::Relaxed)
}

/// The palette in use.
#[inline]
pub fn theme() -> &'static Palette {
    if light_theme_in_use() { &LIGHT } else { &DARK }
}

/// Changes the palette for the whole app. The caller redraws its windows afterwards.
pub fn use_light_theme(light: bool) {
    LIGHT_THEME.store(light, Ordering::Relaxed);
}

#[cfg(test)]
mod tests {
    use super::{DARK, LIGHT, Palette};

    /// Risk: text on a sheet, a hovered or chosen row, a menu or a filled button becomes too
    /// faint to read (WCAG AA 4.5:1), or a status dot disappears into its background (3:1).
    #[test]
    fn both_themes_keep_text_and_status_readable() {
        for (name, palette) in [("dark", DARK), ("light", LIGHT)] {
            check(name, &palette);
        }
    }

    fn check(theme: &str, p: &Palette) {
        let surfaces = [
            ("canvas", p.canvas),
            ("surface", p.surface),
            ("popover", p.popover),
            ("sunk", p.sunk),
            ("hovered row", p.hover.over(p.surface)),
            ("hovered menu item", p.hover.over(p.popover)),
        ];
        let words = [
            ("text", p.text),
            ("text2", p.text2),
            ("text3", p.text3),
            ("warn_text", p.warn_text),
            ("bad_text", p.bad_text),
        ];
        let dots = [
            ("ok", p.ok),
            ("warn", p.warn),
            ("bad", p.bad),
            ("chart", p.chart),
        ];
        for (below, background) in surfaces {
            for (what, color) in words {
                assert_ratio(theme, what, below, color.contrast_ratio(background), 4.5);
            }
            for (what, color) in dots {
                assert_ratio(theme, what, below, color.contrast_ratio(background), 3.0);
            }
        }
        for (below, background) in [
            ("chosen row", p.selected.over(p.surface)),
            ("segment", p.thumb),
        ] {
            for (what, color) in [("text", p.text), ("text2", p.text2)] {
                assert_ratio(theme, what, below, color.contrast_ratio(background), 4.5);
            }
        }
        for (below, background) in [
            ("accent", p.accent),
            ("accent_hover", p.accent_hover),
            ("accent_press", p.accent_press),
            ("bad_fill", p.bad_fill),
        ] {
            let ratio = p.on_accent.contrast_ratio(background);
            assert_ratio(theme, "on_accent", below, ratio, 4.5);
        }
    }

    fn assert_ratio(theme: &str, what: &str, below: &str, ratio: f64, least: f64) {
        assert!(
            ratio >= least,
            "{theme}: {what} on {below} is {ratio:.2}:1, needs {least}:1"
        );
    }
}
