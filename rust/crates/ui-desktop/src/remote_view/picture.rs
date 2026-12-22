//! The picture of a device, in tiles. Only the tiles that changed go to the graphics card.

use std::sync::Arc;

use gpui::{App, Bounds, Corners, Pixels, Point, RenderImage, Window, point, px, size};
use image::{Frame, RgbaImage};
use labtether_rfb::{Rect, Tile};

/// This far from the edge the pointer has the edge of a large screen in view already.
const PAN_MARGIN: Pixels = px(40.0);

struct Piece {
    area: Rect,
    /// `area` and one more pixel around it, see [`Tile`].
    outer: Rect,
    image: Arc<RenderImage>,
}

#[derive(Default)]
pub(crate) struct Picture {
    width: u32,
    height: u32,
    pieces: Vec<Option<Piece>>,
}

/// Tiles that nothing shows any more and that the graphics card still holds.
#[must_use]
pub(crate) struct Leftover(Vec<Arc<RenderImage>>);

impl Leftover {
    /// Takes them off the graphics card.
    pub fn forget(self, window: &mut Window, cx: &mut App) {
        for image in self.0 {
            cx.drop_image(image, Some(&mut *window));
        }
    }
}

impl Picture {
    pub fn update(&mut self, tiles: Vec<Tile>, width: u32, height: u32) -> Leftover {
        let mut old = Vec::new();
        if (self.width, self.height) != (width, height) {
            old = self.clear().0;
            self.width = width;
            self.height = height;
        }
        for tile in tiles {
            if self.pieces.len() <= tile.index {
                self.pieces.resize_with(tile.index + 1, || None);
            }
            let (across, down) = (tile.outer.width, tile.outer.height);
            // GPUI wants blue first, too, so the name of the type does not matter.
            let Some(pixels) = RgbaImage::from_raw(across, down, tile.pixels) else {
                continue;
            };
            let piece = Piece {
                area: tile.area,
                outer: tile.outer,
                image: Arc::new(RenderImage::new(vec![Frame::new(pixels)])),
            };
            let before = self.pieces[tile.index].replace(piece);
            old.extend(before.map(|piece| piece.image));
        }
        Leftover(old)
    }

    pub fn clear(&mut self) -> Leftover {
        let before = std::mem::take(self);
        let pieces = before.pieces.into_iter().flatten();
        Leftover(pieces.map(|piece| piece.image).collect())
    }

    /// All of the screen.
    pub fn whole(&self) -> Rect {
        Rect {
            x: 0,
            y: 0,
            width: self.width,
            height: self.height,
        }
    }

    /// What there is to draw. It stays as it is when the picture changes.
    pub fn pieces(&self) -> Vec<Drawing> {
        let pieces = self.pieces.iter().flatten();
        pieces
            .map(|piece| Drawing {
                area: piece.area,
                outer: piece.outer,
                image: Arc::clone(&piece.image),
            })
            .collect()
    }
}

pub(crate) struct Drawing {
    area: Rect,
    outer: Rect,
    image: Arc<RenderImage>,
}

impl Drawing {
    pub fn paint(self, place: Place, window: &mut Window) {
        let area = self.area.overlap(place.part);
        if area.is_empty() {
            return;
        }
        let (area, outer) = (place.bounds_of(area), place.bounds_of(self.outer));
        // It fails only when the graphics card has no room left. The next picture tries again.
        let _ = window.paint_image(area, outer, Corners::default(), self.image, 0, false);
    }
}

/// How the screen of the device, or one of its monitors, lies in the window.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Place {
    /// What there is to see.
    part: Rect,
    /// Where the upper left corner of `part` is.
    origin: Point<Pixels>,
    /// Width of one pixel of the device.
    scale: f32,
}

impl Place {
    /// All of `part`, as large as it fits into `view`.
    pub fn scaled(view: Bounds<Pixels>, part: Rect) -> Self {
        let across = f32::from(view.size.width) / part.width.max(1) as f32;
        let down = f32::from(view.size.height) / part.height.max(1) as f32;
        Self::with(view, part, across.min(down), Point::default())
    }

    /// Pixel for pixel. `pan` says which part of a large screen is in view, from 0 to 1.
    pub fn real_size(view: Bounds<Pixels>, part: Rect, pan: Point<f32>, window_scale: f32) -> Self {
        let mut place = Self::with(view, part, 1.0 / window_scale, pan);
        // On whole pixels of the window, or the text blurs.
        let whole = |at: Pixels| px((f32::from(at) * window_scale).round() / window_scale);
        place.origin = place.origin.map(whole);
        place
    }

    fn with(view: Bounds<Pixels>, part: Rect, scale: f32, pan: Point<f32>) -> Self {
        let start = |start: Pixels, room: Pixels, length: u32, pan: f32| {
            let left = room - px(length as f32 * scale);
            start + left * if left < px(0.0) { pan } else { 0.5 }
        };
        Self {
            part,
            origin: point(
                start(view.origin.x, view.size.width, part.width, pan.x),
                start(view.origin.y, view.size.height, part.height, pan.y),
            ),
            scale,
        }
    }

    fn bounds_of(self, rect: Rect) -> Bounds<Pixels> {
        let along = |at: u32, start: u32| px((at as f32 - start as f32) * self.scale);
        let at = |x: u32, y: u32| point(along(x, self.part.x), along(y, self.part.y));
        let start = self.origin + at(rect.x, rect.y);
        let end = self.origin + at(rect.x + rect.width, rect.y + rect.height);
        Bounds::new(start, size(end.x - start.x, end.y - start.y))
    }

    /// The pixel of the device under the pointer. Beside the picture it is the nearest one.
    pub fn pixel_at(self, pointer: Point<Pixels>) -> (u32, u32) {
        let on_device = |at: Pixels, start: u32, length: u32| {
            let pixel = (f32::from(at) / self.scale).floor().max(0.0);
            start + (pixel as u32).min(length.saturating_sub(1))
        };
        let (inside, part) = (pointer - self.origin, self.part);
        (
            on_device(inside.x, part.x, part.width),
            on_device(inside.y, part.y, part.height),
        )
    }
}

/// Moves a large screen with the pointer: at the left edge of the view is the left edge of the
/// screen, and so on.
pub(crate) fn pan_to(pointer: Point<Pixels>, view: Bounds<Pixels>) -> Point<f32> {
    let part = |at: Pixels, room: Pixels| {
        let room = (room - PAN_MARGIN * 2.0).max(px(1.0));
        ((at - PAN_MARGIN) / room).clamp(0.0, 1.0)
    };
    let inside = pointer - view.origin;
    point(
        part(inside.x, view.size.width),
        part(inside.y, view.size.height),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view(width: f32, height: f32) -> Bounds<Pixels> {
        Bounds::new(point(px(200.0), px(100.0)), size(px(width), px(height)))
    }

    fn screen(x: u32, width: u32, height: u32) -> Rect {
        Rect {
            x,
            y: 0,
            width,
            height,
        }
    }

    /// Risk: a click lands beside what the person pointed at.
    #[test]
    fn a_click_goes_to_the_pixel_under_the_pointer() {
        let device = screen(0, 1600, 1200);
        let scaled = Place::scaled(view(800.0, 900.0), device);
        // 800 x 600, with 150 above and below.
        for (pointer, pixel) in [
            ((200.0, 250.0), (0, 0)),
            ((600.0, 550.0), (800, 600)),
            ((999.9, 849.9), (1599, 1199)),
            // Above the picture.
            ((600.0, 110.0), (800, 0)),
        ] {
            let pointer = point(px(pointer.0), px(pointer.1));
            assert_eq!(scaled.pixel_at(pointer), pixel);
        }
    }

    /// Risk: a click on the second monitor lands on the first one.
    #[test]
    fn a_click_goes_to_the_monitor_in_view() {
        let second = screen(1920, 1600, 1200);
        let scaled = Place::scaled(view(800.0, 600.0), second);
        let middle = point(px(600.0), px(400.0));
        assert_eq!(scaled.pixel_at(middle), (1920 + 800, 600));
        let corner = Place::scaled(view(800.0, 600.0), second).bounds_of(second);
        assert_eq!(corner, view(800.0, 600.0));
    }

    /// Risk: at real size a part of a large screen is out of reach.
    #[test]
    fn every_corner_of_a_large_screen_is_in_reach_at_real_size() {
        let device = screen(0, 3840, 2160);
        for window_scale in [1.0, 2.0] {
            let view = view(900.0, 700.0);
            let corners = [
                (view.origin, (0, 0)),
                (view.bottom_right() - point(px(0.1), px(0.1)), (3839, 2159)),
            ];
            for (pointer, pixel) in corners {
                let pan = pan_to(pointer, view);
                let place = Place::real_size(view, device, pan, window_scale);
                assert_eq!(place.pixel_at(pointer), pixel);
            }
        }
    }
}
