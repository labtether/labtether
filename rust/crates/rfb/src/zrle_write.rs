//! Writes ZRLE, see `zrle` for the reading side.

use flate2::{Compress, Compression, FlushCompress};

use crate::Rect;
use crate::canvas::{BLOCK, Canvas};

const COLOUR_BYTES: usize = 3;
const MAX_PALETTE: usize = 16;
const ROOM: usize = 16 * 1024;

/// Keeps the zlib stream, which goes on from one update to the next.
pub(crate) struct ZrleWriter {
    zlib: Compress,
    plain: Vec<u8>,
    tile: Vec<u32>,
}

impl ZrleWriter {
    pub fn new() -> Self {
        Self {
            zlib: Compress::new(Compression::fast(), true),
            plain: Vec::new(),
            tile: Vec::with_capacity((BLOCK * BLOCK) as usize),
        }
    }

    /// Adds the length and the tiles of `rect` to `out`.
    pub fn write(&mut self, canvas: &Canvas, rect: Rect, red_first: bool, out: &mut Vec<u8>) {
        self.plain.clear();
        for y in (rect.y..rect.y + rect.height).step_by(BLOCK as usize) {
            for x in (rect.x..rect.x + rect.width).step_by(BLOCK as usize) {
                let tile = Rect {
                    x,
                    y,
                    width: BLOCK,
                    height: BLOCK,
                };
                let tile = tile.overlap(rect);
                canvas.read(tile, &mut self.tile);
                if red_first {
                    for pixel in &mut self.tile {
                        *pixel = pixel.swap_bytes() >> 8;
                    }
                }
                write_tile(&self.tile, tile.width as usize, &mut self.plain);
            }
        }
        let start = out.len();
        out.extend_from_slice(&[0; 4]);
        self.compress(out);
        let length = (out.len() - start - 4) as u32;
        out[start..start + 4].copy_from_slice(&length.to_be_bytes());
    }

    fn compress(&mut self, out: &mut Vec<u8>) {
        let mut left = self.plain.as_slice();
        loop {
            out.reserve(left.len() / 4 + ROOM);
            let before = self.zlib.total_in();
            // Cannot fail: the stream is new or goes on, and there is room.
            let _ = self.zlib.compress_vec(left, out, FlushCompress::Sync);
            let read = (self.zlib.total_in() - before) as usize;
            left = &left[read.min(left.len())..];
            // Room that is left over means that everything is out.
            if left.is_empty() && out.len() < out.capacity() {
                return;
            }
        }
    }
}

/// The colours of a tile, if there are few, and how many runs of one colour it has.
struct Colours {
    palette: Vec<u32>,
    is_few: bool,
    runs: usize,
}

fn colours(pixels: &[u32]) -> Colours {
    let mut found = Colours {
        palette: Vec::with_capacity(MAX_PALETTE),
        is_few: true,
        runs: 0,
    };
    let mut last = None;
    for &pixel in pixels {
        if last == Some(pixel) {
            continue;
        }
        last = Some(pixel);
        found.runs += 1;
        if found.is_few && !found.palette.contains(&pixel) {
            found.is_few = found.palette.len() < MAX_PALETTE;
            if found.is_few {
                found.palette.push(pixel);
            }
        }
    }
    found
}

fn put_colour(colour: u32, out: &mut Vec<u8>) {
    out.extend_from_slice(&colour.to_le_bytes()[..COLOUR_BYTES]);
}

/// Writes the tile in the form that takes the fewest bytes before compression.
fn write_tile(pixels: &[u32], width: usize, out: &mut Vec<u8>) {
    let found = colours(pixels);
    if let [only] = found.palette[..]
        && found.is_few
    {
        out.push(1);
        return put_colour(only, out);
    }
    let bits = match found.palette.len() {
        ..=2 => 1,
        3 | 4 => 2,
        _ => 4,
    };
    let rows = pixels.len() / width.max(1);
    let packed = found.palette.len() * COLOUR_BYTES + rows * (width * bits).div_ceil(8);
    let plain = pixels.len() * COLOUR_BYTES;
    let runs = found.runs * (COLOUR_BYTES + 1);
    if found.is_few && packed <= runs {
        out.push(found.palette.len() as u8);
        for &colour in &found.palette {
            put_colour(colour, out);
        }
        write_packed(pixels, width, bits, &found.palette, out);
    } else if runs < plain {
        out.push(128);
        write_runs(pixels, out);
    } else {
        out.push(0);
        for &pixel in pixels {
            put_colour(pixel, out);
        }
    }
}

fn write_packed(pixels: &[u32], width: usize, bits: usize, palette: &[u32], out: &mut Vec<u8>) {
    for row in pixels.chunks(width.max(1)) {
        let (mut byte, mut used) = (0_u8, 0);
        for pixel in row {
            let index = palette.iter().position(|colour| colour == pixel);
            byte = (byte << bits) | index.unwrap_or(0) as u8;
            used += bits;
            if used == 8 {
                out.push(byte);
                (byte, used) = (0, 0);
            }
        }
        if used > 0 {
            out.push(byte << (8 - used));
        }
    }
}

fn write_runs(pixels: &[u32], out: &mut Vec<u8>) {
    for run in pixels.chunk_by(|a, b| a == b) {
        put_colour(run[0], out);
        let mut rest = run.len() - 1;
        while rest >= 255 {
            out.push(255);
            rest -= 255;
        }
        out.push(rest as u8);
    }
}
