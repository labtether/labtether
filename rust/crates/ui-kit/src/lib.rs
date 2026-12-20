//! Shared design tokens and WCAG AA contrast checks for LabTether's GPUI interface.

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
    pub border: Rgb,
    pub text_primary: Rgb,
    pub text_secondary: Rgb,
    pub status_online: Rgb,
    pub status_warn: Rgb,
    pub status_error: Rgb,
}

pub const DARK_PALETTE: Palette = Palette {
    canvas: Rgb::new(15, 18, 22),
    panel: Rgb::new(23, 27, 34),
    border: Rgb::new(48, 55, 66),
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

    /// Risk: readable body/secondary text or status labels drop below WCAG AA 4.5:1 contrast.
    #[test]
    fn dark_palette_meets_wcag_aa_contrast() {
        for bg in [DARK_PALETTE.canvas, DARK_PALETTE.panel] {
            assert!(
                DARK_PALETTE.text_primary.contrast_ratio(bg) >= 4.5,
                "primary text must meet WCAG AA 4.5:1"
            );
            assert!(
                DARK_PALETTE.text_secondary.contrast_ratio(bg) >= 4.5,
                "secondary text must meet WCAG AA 4.5:1"
            );
            assert!(
                DARK_PALETTE.status_online.contrast_ratio(bg) >= 4.5,
                "online status text must meet WCAG AA 4.5:1"
            );
            assert!(
                DARK_PALETTE.status_warn.contrast_ratio(bg) >= 4.5,
                "warn status text must meet WCAG AA 4.5:1"
            );
            assert!(
                DARK_PALETTE.status_error.contrast_ratio(bg) >= 4.5,
                "error status text must meet WCAG AA 4.5:1"
            );
        }
    }
}
