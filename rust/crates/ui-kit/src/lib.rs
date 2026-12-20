//! Shared design tokens and WCAG AA contrast checks for LabTether's GPUI interface.

#[cfg(feature = "gpui")]
pub mod components;
#[cfg(feature = "gpui")]
pub mod primitives;

#[cfg(feature = "gpui")]
pub use components::{empty_panel, filter_pill, key_value_row, page_title, section_card};
#[cfg(feature = "gpui")]
pub use primitives::{action_button, metric_cell, nav_button, status_badge};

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

#[derive(Debug, Clone, Copy)]
pub struct Palette {
    pub canvas: Rgb,
    pub panel: Rgb,
    pub surface_hover: Rgb,
    pub surface_selected: Rgb,
    pub border: Rgb,
    pub accent: Rgb,
    pub text_on_accent: Rgb,
    pub text_primary: Rgb,
    pub text_secondary: Rgb,
    pub status_online: Rgb,
    pub status_warn: Rgb,
    pub status_error: Rgb,
}

pub const DARK_PALETTE: Palette = Palette {
    canvas: Rgb::new(15, 18, 22),
    panel: Rgb::new(23, 27, 34),
    surface_hover: Rgb::new(31, 37, 47),
    surface_selected: Rgb::new(36, 46, 61),
    border: Rgb::new(48, 55, 66),
    accent: Rgb::new(82, 168, 255),
    text_on_accent: Rgb::new(12, 16, 22),
    text_primary: Rgb::new(238, 242, 246),
    text_secondary: Rgb::new(164, 174, 188),
    status_online: Rgb::new(66, 201, 126),
    status_warn: Rgb::new(238, 180, 68),
    status_error: Rgb::new(244, 108, 108),
};

#[cfg(feature = "gpui")]
pub fn to_gpui_rgb(color: Rgb) -> gpui::Rgba {
    gpui::rgb(color.hex())
}

#[cfg(test)]
mod tests {
    use super::DARK_PALETTE;

    /// Risk: readable text, accent text, or status labels on any surface drop below WCAG AA 4.5:1.
    #[test]
    fn dark_palette_meets_wcag_aa_contrast() {
        let surfaces = [
            ("canvas", DARK_PALETTE.canvas),
            ("panel", DARK_PALETTE.panel),
            ("surface_hover", DARK_PALETTE.surface_hover),
            ("surface_selected", DARK_PALETTE.surface_selected),
        ];
        let foregrounds = [
            ("text_primary", DARK_PALETTE.text_primary),
            ("text_secondary", DARK_PALETTE.text_secondary),
            ("accent", DARK_PALETTE.accent),
            ("status_online", DARK_PALETTE.status_online),
            ("status_warn", DARK_PALETTE.status_warn),
            ("status_error", DARK_PALETTE.status_error),
        ];

        for (bg_name, bg) in surfaces {
            for (fg_name, fg) in foregrounds {
                let ratio = fg.contrast_ratio(bg);
                assert!(
                    ratio >= 4.5,
                    "{fg_name} on {bg_name} contrast ratio {ratio:.2} must meet WCAG AA 4.5:1"
                );
            }
        }

        let accent_ratio = DARK_PALETTE
            .text_on_accent
            .contrast_ratio(DARK_PALETTE.accent);
        assert!(
            accent_ratio >= 4.5,
            "text_on_accent on accent contrast ratio {accent_ratio:.2} must meet WCAG AA 4.5:1"
        );
    }
}
