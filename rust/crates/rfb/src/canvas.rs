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
    /// a visible BGR pixel that changed count as changed; the unused fourth byte is ignored.
    pub fn put(&mut self, rect: Rect, source: &[u8], stride: usize) {
        let local = Rect {
            x: 0,
            y: 0,
            width: rect.width,
            height: rect.height,
        };
        self.put_dirty(rect, source, stride, &[local]);
    }

    /// Takes over only the `dirty` sub-rectangles (in coordinates relative to `origin`) from a
    /// `source` buffer sized for `origin` with row `stride`. Only blocks with a visible BGR pixel
    /// that changed count as changed; the unused fourth byte is ignored.
    pub fn put_dirty(&mut self, origin: Rect, source: &[u8], stride: usize, dirty: &[Rect]) {
        let part = self.clip(origin);
        if part != origin || stride < origin.width as usize * PIXEL_BYTES {
            return;
        }
        let bounds = Rect {
            x: 0,
            y: 0,
            width: origin.width,
            height: origin.height,
        };
        let columns = self.width.div_ceil(BLOCK);
        for raw in dirty {
            let local = raw.overlap(bounds);
            if local.is_empty() {
                continue;
            }
            for dy in local.y..local.bottom() {
                let row_start = dy as usize * stride;
                let Some(row) = source.get(row_start..row_start + stride) else {
                    break;
                };
                let dst_y = origin.y + dy;
                let mut dx = local.x;
                while dx < local.right() {
                    let dst_x = origin.x + dx;
                    let block_end = ((dst_x / BLOCK + 1) * BLOCK).min(origin.x + local.right());
                    let span = block_end - dst_x;
                    let from = dx as usize * PIXEL_BYTES;
                    let count = span as usize * PIXEL_BYTES;
                    let at = (dst_y as usize * self.width as usize + dst_x as usize) * PIXEL_BYTES;
                    let Some(new) = row.get(from..from + count) else {
                        return;
                    };
                    let old = &mut self.pixels[at..at + count];
                    if copy_if_bgr_changed(old, new) {
                        self.changed[(dst_y / BLOCK * columns + dst_x / BLOCK) as usize] = true;
                    }
                    dx += span;
                }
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

const BGR_MASK: u32 = 0x00ff_ffff;

fn copy_if_bgr_changed(old: &mut [u8], new: &[u8]) -> bool {
    let old_px = old.as_chunks_mut::<PIXEL_BYTES>().0;
    let new_px = new.as_chunks::<PIXEL_BYTES>().0;
    let Some(start) = old_px.iter().zip(new_px.iter()).position(|(dst, src)| {
        (u32::from_le_bytes(*dst) ^ u32::from_le_bytes(*src)) & BGR_MASK != 0
    }) else {
        return false;
    };
    for (dst, src) in old_px[start..].iter_mut().zip(&new_px[start..]) {
        *dst = [src[0], src[1], src[2], 0];
    }
    true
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
