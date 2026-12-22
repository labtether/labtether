//! The screen as the device last saw it, and which blocks of it a viewer does not have yet.

use crate::Rect;

/// Width and height of a block, which is also a tile of ZRLE.
pub(crate) const BLOCK: u32 = 64;
const PIXEL_BYTES: usize = 4;

/// A picture that lies over the screen, for a viewer without a pointer of their own.
/// Blue, green, red and how much of it covers the screen, already multiplied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Overlay {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

/// Pixels are blue, green, red and an unused byte.
#[derive(Default)]
pub struct Canvas {
    width: u32,
    height: u32,
    pixels: Vec<u8>,
    /// The viewer does not have these blocks.
    changed: Vec<bool>,
    /// The device may have drawn on these blocks since they were read.
    stale: Vec<bool>,
    overlay: Option<Overlay>,
}

impl Canvas {
    /// A black screen that has not been read yet.
    pub fn new(width: u32, height: u32) -> Self {
        let blocks = width.div_ceil(BLOCK) as usize * height.div_ceil(BLOCK) as usize;
        Self {
            width,
            height,
            pixels: vec![0; width as usize * height as usize * PIXEL_BYTES],
            changed: vec![true; blocks],
            stale: vec![true; blocks],
            overlay: None,
        }
    }

    pub const fn width(&self) -> u32 {
        self.width
    }

    pub const fn height(&self) -> u32 {
        self.height
    }

    pub const fn whole(&self) -> Rect {
        Rect {
            x: 0,
            y: 0,
            width: self.width,
            height: self.height,
        }
    }

    /// The part of `rect` that lies on the screen.
    pub fn clip(&self, rect: Rect) -> Rect {
        rect.overlap(self.whole())
    }

    /// The viewer needs this part again, whether it changed or not.
    pub fn mark_changed(&mut self, rect: Rect) {
        for index in self.blocks(rect) {
            self.changed[index] = true;
        }
    }

    /// The device drew here.
    pub fn mark_stale(&mut self, rect: Rect) {
        for index in self.blocks(rect) {
            self.stale[index] = true;
        }
    }

    pub fn is_stale(&self, area: Rect) -> bool {
        self.blocks(area).any(|index| self.stale[index])
    }

    pub fn is_changed(&self, area: Rect) -> bool {
        self.blocks(area).any(|index| self.changed[index])
    }

    /// The parts of `area` to read from the device again. They count as read.
    pub fn take_stale(&mut self, area: Rect) -> Vec<Rect> {
        let columns = self.width.div_ceil(BLOCK);
        let (part, whole) = (self.clip(area), self.whole());
        take(&mut self.stale, columns, part, whole)
    }

    /// The parts of `area` that the viewer does not have. They count as sent.
    pub(crate) fn take_changed(&mut self, area: Rect) -> Vec<Rect> {
        let columns = self.width.div_ceil(BLOCK);
        let (part, whole) = (self.clip(area), self.whole());
        take(&mut self.changed, columns, part, whole)
    }

    /// Takes over `rect` from `source`, which has `stride` bytes for each row. Only blocks with
    /// a pixel that is different count as changed.
    pub fn put(&mut self, rect: Rect, source: &[u8], stride: usize) {
        let part = self.clip(rect);
        if part != rect || stride < rect.width as usize * PIXEL_BYTES {
            return;
        }
        let columns = self.width.div_ceil(BLOCK);
        for (y, row) in (rect.y..rect.bottom()).zip(source.chunks(stride)) {
            let mut x = rect.x;
            while x < rect.right() {
                let end = ((x / BLOCK + 1) * BLOCK).min(rect.right());
                let from = (x - rect.x) as usize * PIXEL_BYTES;
                let count = (end - x) as usize * PIXEL_BYTES;
                let at = (y as usize * self.width as usize + x as usize) * PIXEL_BYTES;
                let Some(new) = row.get(from..from + count) else {
                    return;
                };
                let old = &mut self.pixels[at..at + count];
                if *old != *new {
                    old.copy_from_slice(new);
                    self.changed[(y / BLOCK * columns + x / BLOCK) as usize] = true;
                }
                x = end;
            }
        }
    }

    /// Moves, changes or removes the picture on top.
    pub fn set_overlay(&mut self, overlay: Option<Overlay>) {
        if self.overlay == overlay {
            return;
        }
        for overlay in [&self.overlay, &overlay].into_iter().flatten() {
            let start = |at: i32| u32::try_from(at).unwrap_or(0);
            let end = |at: i32, length: u32| {
                u32::try_from(i64::from(at) + i64::from(length)).unwrap_or(0)
            };
            let (x, y) = (start(overlay.x), start(overlay.y));
            let rect = Rect {
                x,
                y,
                width: end(overlay.x, overlay.width).saturating_sub(x),
                height: end(overlay.y, overlay.height).saturating_sub(y),
            };
            for index in self.blocks(rect) {
                self.changed[index] = true;
            }
        }
        self.overlay = overlay;
    }

    /// The pixels of `rect` as numbers, row by row, with the overlay on them.
    pub(crate) fn read(&self, rect: Rect, out: &mut Vec<u32>) {
        out.clear();
        for y in rect.y..rect.bottom() {
            let at = (y as usize * self.width as usize + rect.x as usize) * PIXEL_BYTES;
            let row = &self.pixels[at..at + rect.width as usize * PIXEL_BYTES];
            let row = row.as_chunks::<PIXEL_BYTES>().0;
            out.extend(row.iter().map(|[b, g, r, _]| colour(*b, *g, *r)));
        }
        if let Some(overlay) = &self.overlay {
            overlay.draw(rect, out);
        }
    }

    fn blocks(&self, rect: Rect) -> impl Iterator<Item = usize> + use<> {
        let rect = self.clip(rect);
        let columns = self.width.div_ceil(BLOCK);
        let across = rect.x / BLOCK..rect.right().div_ceil(BLOCK);
        let down = if rect.is_empty() {
            0..0
        } else {
            rect.y / BLOCK..rect.bottom().div_ceil(BLOCK)
        };
        down.flat_map(move |row| {
            across
                .clone()
                .map(move |column| (row * columns + column) as usize)
        })
    }
}

impl Overlay {
    fn draw(&self, rect: Rect, out: &mut [u32]) {
        for (row, pixels) in self
            .pixels
            .chunks_exact(self.width.max(1) as usize * PIXEL_BYTES)
            .enumerate()
        {
            let y = i64::from(self.y) + row as i64 - i64::from(rect.y);
            if !(0..i64::from(rect.height)).contains(&y) {
                continue;
            }
            for (column, [b, g, r, cover]) in pixels.as_chunks::<PIXEL_BYTES>().0.iter().enumerate()
            {
                let x = i64::from(self.x) + column as i64 - i64::from(rect.x);
                if !(0..i64::from(rect.width)).contains(&x) {
                    continue;
                }
                let at = &mut out[(y * i64::from(rect.width) + x) as usize];
                let [under_b, under_g, under_r, _] = at.to_le_bytes();
                let mix = |over: u8, under: u8| {
                    let left = u32::from(255 - *cover) * u32::from(under) / 255;
                    (u32::from(over) + left).min(255) as u8
                };
                *at = colour(mix(*b, under_b), mix(*g, under_g), mix(*r, under_r));
            }
        }
    }
}

pub(crate) const fn colour(blue: u8, green: u8, red: u8) -> u32 {
    u32::from_le_bytes([blue, green, red, 0])
}

/// Takes the marks in `area` and joins blocks beside and below each other into rectangles.
fn take(marks: &mut [bool], columns: u32, area: Rect, whole: Rect) -> Vec<Rect> {
    let mut rects: Vec<Rect> = Vec::new();
    if area.is_empty() {
        return rects;
    }
    for row in area.y / BLOCK..area.bottom().div_ceil(BLOCK) {
        let mut run: Option<Rect> = None;
        for column in area.x / BLOCK..area.right().div_ceil(BLOCK) {
            let mark = &mut marks[(row * columns + column) as usize];
            if std::mem::take(mark) {
                run.get_or_insert(Rect {
                    x: column * BLOCK,
                    y: row * BLOCK,
                    width: 0,
                    height: BLOCK,
                })
                .width += BLOCK;
            } else if let Some(run) = run.take() {
                join(&mut rects, run);
            }
        }
        if let Some(run) = run {
            join(&mut rects, run);
        }
    }
    rects.iter().map(|rect| rect.overlap(whole)).collect()
}

fn join(rects: &mut Vec<Rect>, run: Rect) {
    let above = rects
        .iter_mut()
        .rev()
        .find(|rect| rect.x == run.x && rect.width == run.width && rect.y + rect.height == run.y);
    match above {
        Some(above) => above.height += run.height,
        None => rects.push(run),
    }
}
