//! A copy of the screen of the device, and which parts of it changed.

use crate::RfbError;

/// Width and height of a tile. Only tiles that changed are drawn again.
pub const TILE: u32 = 256;
/// Largest screen this app shows: 8K.
const MAX_SIDE: u32 = 16_384;
const MAX_PIXELS: u64 = 7_680 * 4_320;
/// Blue, green, red and an unused byte that is always 255.
const PIXEL_BYTES: usize = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl Rect {
    pub const fn right(self) -> u32 {
        self.x + self.width
    }

    pub const fn bottom(self) -> u32 {
        self.y + self.height
    }

    pub const fn is_empty(self) -> bool {
        self.width == 0 || self.height == 0
    }

    /// What both have in common, which is empty when they do not touch.
    #[must_use]
    pub fn overlap(self, other: Self) -> Self {
        let (x, y) = (self.x.max(other.x), self.y.max(other.y));
        Self {
            x,
            y,
            width: self.right().min(other.right()).saturating_sub(x),
            height: self.bottom().min(other.bottom()).saturating_sub(y),
        }
    }
}

/// A part of the screen, ready to draw. `pixels` covers `outer`, which is `area` and one more
/// pixel on each side that has a neighbour, so that a scaled picture has no lines between tiles.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tile {
    pub index: usize,
    pub area: Rect,
    pub outer: Rect,
    pub pixels: Vec<u8>,
}

#[derive(Default)]
pub struct Screen {
    width: u32,
    height: u32,
    pixels: Vec<u8>,
    changed: Vec<bool>,
}

impl Screen {
    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    /// A black screen of this size.
    pub(crate) fn resize(&mut self, width: u32, height: u32) -> Result<(), RfbError> {
        let too_large = width > MAX_SIDE
            || height > MAX_SIDE
            || u64::from(width) * u64::from(height) > MAX_PIXELS;
        if too_large {
            return Err(RfbError::ScreenTooLarge);
        }
        if width == 0 || height == 0 {
            return Err(RfbError::BadData);
        }
        let pixels = width as usize * height as usize;
        self.width = width;
        self.height = height;
        self.pixels.clear();
        self.pixels.reserve_exact(pixels * PIXEL_BYTES);
        for _ in 0..pixels {
            self.pixels.extend_from_slice(&[0, 0, 0, 255]);
        }
        let tiles = width.div_ceil(TILE) as usize * height.div_ceil(TILE) as usize;
        self.changed = vec![true; tiles];
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn pixels(&self) -> &[u8] {
        &self.pixels
    }

    pub fn whole(&self) -> Rect {
        Rect {
            x: 0,
            y: 0,
            width: self.width,
            height: self.height,
        }
    }

    pub(crate) fn contains(&self, rect: Rect) -> bool {
        rect.right() <= self.width && rect.bottom() <= self.height
    }

    /// Writes `pixels`, row by row. The caller checked that `rect` lies on the screen.
    pub(crate) fn put(&mut self, rect: Rect, pixels: &[u8]) {
        let row_bytes = rect.width as usize * PIXEL_BYTES;
        if row_bytes == 0 {
            return;
        }
        for (row, bytes) in (rect.y..rect.bottom()).zip(pixels.chunks_exact(row_bytes)) {
            let start = self.offset(rect.x, row);
            self.pixels[start..start + row_bytes].copy_from_slice(bytes);
        }
        self.mark(rect);
    }

    /// Copies `to`-sized pixels from another place on the screen. The two may overlap.
    pub(crate) fn copy(&mut self, from_x: u32, from_y: u32, to: Rect) {
        let row_bytes = to.width as usize * PIXEL_BYTES;
        for step in 0..to.height {
            let row = if from_y < to.y {
                to.height - 1 - step
            } else {
                step
            };
            let from = self.offset(from_x, from_y + row);
            let target = self.offset(to.x, to.y + row);
            self.pixels.copy_within(from..from + row_bytes, target);
        }
        self.mark(to);
    }

    pub fn has_changes(&self) -> bool {
        self.changed.contains(&true)
    }

    /// The tiles that changed since the last call.
    pub fn take_changed(&mut self) -> Vec<Tile> {
        let columns = self.width.div_ceil(TILE) as usize;
        let mut tiles = Vec::new();
        for index in 0..self.changed.len() {
            if std::mem::take(&mut self.changed[index]) {
                tiles.push(self.tile(index, columns));
            }
        }
        tiles
    }

    fn tile(&self, index: usize, columns: usize) -> Tile {
        let x = (index % columns) as u32 * TILE;
        let y = (index / columns) as u32 * TILE;
        let area = Rect {
            x,
            y,
            width: TILE.min(self.width - x),
            height: TILE.min(self.height - y),
        };
        let outer = self.one_pixel_more(area);
        let row_bytes = outer.width as usize * PIXEL_BYTES;
        let mut pixels = Vec::with_capacity(row_bytes * outer.height as usize);
        for row in outer.y..outer.bottom() {
            let start = self.offset(outer.x, row);
            pixels.extend_from_slice(&self.pixels[start..start + row_bytes]);
        }
        Tile {
            index,
            area,
            outer,
            pixels,
        }
    }

    fn one_pixel_more(&self, rect: Rect) -> Rect {
        let (x, y) = (rect.x.saturating_sub(1), rect.y.saturating_sub(1));
        Rect {
            x,
            y,
            width: (rect.right() + 1).min(self.width) - x,
            height: (rect.bottom() + 1).min(self.height) - y,
        }
    }

    /// Marks every tile that shows a pixel of `rect`, also on its edge.
    fn mark(&mut self, rect: Rect) {
        if rect.is_empty() {
            return;
        }
        let rect = self.one_pixel_more(rect);
        let columns = self.width.div_ceil(TILE);
        for row in rect.y / TILE..=(rect.bottom() - 1) / TILE {
            for column in rect.x / TILE..=(rect.right() - 1) / TILE {
                self.changed[(row * columns + column) as usize] = true;
            }
        }
    }

    fn offset(&self, x: u32, y: u32) -> usize {
        (y as usize * self.width as usize + x as usize) * PIXEL_BYTES
    }
}
