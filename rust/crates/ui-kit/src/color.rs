//! Turns the GPUI-free tokens into GPUI colours.

use gpui::{Hsla, Rgba};

use crate::tokens::{Rgb, Tint};

/// A token that GPUI can paint with.
pub trait Paint: Copy {
    fn paint(self) -> Hsla;
}

impl Paint for Rgb {
    fn paint(self) -> Hsla {
        gpui::rgb(self.hex()).into()
    }
}

impl Paint for Tint {
    fn paint(self) -> Hsla {
        let mut color: Rgba = gpui::rgb(self.color.hex());
        color.a = self.alpha;
        color.into()
    }
}

/// Paints a token. `solid(theme().text)` reads better inside long builder chains.
pub fn solid(token: impl Paint) -> Hsla {
    token.paint()
}
