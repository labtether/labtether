//! A QR code.

use gpui::{Bounds, IntoElement, Styled, canvas, fill, point, px, size};

use crate::color::solid;
use crate::tokens::{QR_DARK, QR_LIGHT};

/// Draws a square of `side` by `side` parts, each `scale` pixels wide. `bars` are dark parts
/// next to each other: row, first column and how many. The light border is part of `side`.
pub fn qr_code(
    side: usize,
    scale: f32,
    bars: impl IntoIterator<Item = (usize, usize, usize)> + 'static,
) -> impl IntoElement {
    let at = move |parts: usize| px(parts as f32 * scale);
    canvas(
        |_, _, _| (),
        move |bounds, (), window, _| {
            // Whole pixels, or thin light lines show between the rows.
            let ratio = window.scale_factor();
            let start = bounds
                .origin
                .map(|edge| px((f32::from(edge) * ratio).round() / ratio));
            let whole = Bounds::new(start, size(at(side), at(side)));
            window.paint_quad(fill(whole, solid(QR_LIGHT)));
            for (row, first, length) in bars {
                let origin = start + point(at(first), at(row));
                let bar = Bounds::new(origin, size(at(length), at(1)));
                window.paint_quad(fill(bar, solid(QR_DARK)));
            }
        },
    )
    .flex_none()
    .size(at(side))
}
