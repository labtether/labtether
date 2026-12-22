//! ZRLE: tiles of 64 by 64 pixels, as runs or with a small palette, compressed with zlib.

use flate2::{Decompress, FlushDecompress};

use crate::RfbError;
use crate::screen::{Rect, Screen};

const TILE: u32 = 64;
const TILE_PIXELS: usize = (TILE * TILE) as usize;
/// Blue, green and red. The fourth byte of a pixel is not sent.
const COLOUR_BYTES: usize = 3;
const MAX_PALETTE: usize = 127;
const FIRST_BLOCK: usize = 16 * 1024;

type Colour = [u8; 4];

/// Keeps the zlib stream, which goes on from one update to the next.
pub(crate) struct Zrle {
    zlib: Decompress,
    plain: Vec<u8>,
}

impl Zrle {
    pub fn new() -> Self {
        Self {
            zlib: Decompress::new(true),
            plain: Vec::new(),
        }
    }

    /// The most bytes that a rectangle can need, before and after decompression.
    pub fn most_bytes(rect: Rect) -> usize {
        let pixels = rect.width as usize * rect.height as usize;
        let tiles = rect.width.div_ceil(TILE) as usize * rect.height.div_ceil(TILE) as usize;
        pixels * (COLOUR_BYTES + 1) + tiles * (1 + MAX_PALETTE * COLOUR_BYTES) + FIRST_BLOCK
    }

    pub fn draw(&mut self, data: &[u8], rect: Rect, screen: &mut Screen) -> Result<(), RfbError> {
        self.decompress(data, Self::most_bytes(rect))?;
        let mut input = Input(&self.plain);
        let mut pixels = Vec::with_capacity(TILE_PIXELS * 4);
        for y in (0..rect.height).step_by(TILE as usize) {
            for x in (0..rect.width).step_by(TILE as usize) {
                let tile = Rect {
                    x: rect.x + x,
                    y: rect.y + y,
                    width: TILE.min(rect.width - x),
                    height: TILE.min(rect.height - y),
                };
                pixels.clear();
                read_tile(&mut input, tile, &mut pixels)?;
                screen.put(tile, &pixels);
            }
        }
        Ok(())
    }

    fn decompress(&mut self, mut data: &[u8], limit: usize) -> Result<(), RfbError> {
        self.plain.clear();
        loop {
            if self.plain.len() == self.plain.capacity() {
                self.plain.reserve(self.plain.len().max(FIRST_BLOCK));
            }
            let (read, made) = (self.zlib.total_in(), self.plain.len());
            self.zlib
                .decompress_vec(data, &mut self.plain, FlushDecompress::Sync)
                .map_err(|_| RfbError::BadData)?;
            let read = usize::try_from(self.zlib.total_in() - read).unwrap_or(usize::MAX);
            data = data.get(read..).ok_or(RfbError::BadData)?;
            if self.plain.len() > limit {
                return Err(RfbError::BadData);
            }
            let room_left = self.plain.len() < self.plain.capacity();
            if data.is_empty() && room_left {
                return Ok(());
            }
            if read == 0 && self.plain.len() == made && room_left {
                return Err(RfbError::BadData);
            }
        }
    }
}

struct Input<'a>(&'a [u8]);

impl<'a> Input<'a> {
    fn bytes(&mut self, count: usize) -> Result<&'a [u8], RfbError> {
        let (taken, rest) = self.0.split_at_checked(count).ok_or(RfbError::BadData)?;
        self.0 = rest;
        Ok(taken)
    }

    fn byte(&mut self) -> Result<u8, RfbError> {
        Ok(self.bytes(1)?[0])
    }

    fn colour(&mut self) -> Result<Colour, RfbError> {
        let bytes = self.bytes(COLOUR_BYTES)?;
        Ok([bytes[0], bytes[1], bytes[2], 255])
    }

    fn palette(&mut self, size: usize) -> Result<Vec<Colour>, RfbError> {
        (0..size).map(|_| self.colour()).collect()
    }

    /// Each 255 adds 255, and the last byte adds itself and one.
    fn run_length(&mut self) -> Result<usize, RfbError> {
        let mut length = 1;
        loop {
            let byte = self.byte()?;
            length += usize::from(byte);
            if byte != 255 {
                return Ok(length);
            }
        }
    }
}

fn read_tile(input: &mut Input, tile: Rect, pixels: &mut Vec<u8>) -> Result<(), RfbError> {
    let count = tile.width as usize * tile.height as usize;
    match input.byte()? {
        0 => {
            let bytes = input.bytes(count * COLOUR_BYTES)?;
            for [blue, green, red] in bytes.as_chunks::<COLOUR_BYTES>().0 {
                pixels.extend_from_slice(&[*blue, *green, *red, 255]);
            }
        }
        1 => {
            let colour = input.colour()?;
            fill(pixels, colour, count);
        }
        size @ 2..=16 => {
            let palette = input.palette(usize::from(size))?;
            packed(input, tile, &palette, pixels)?;
        }
        128 => {
            let mut left = count;
            while left > 0 {
                let colour = input.colour()?;
                let length = input.run_length()?;
                left = left.checked_sub(length).ok_or(RfbError::BadData)?;
                fill(pixels, colour, length);
            }
        }
        size @ 130..=255 => {
            let palette = input.palette(usize::from(size) - 128)?;
            let mut left = count;
            while left > 0 {
                let index = input.byte()?;
                let length = if index < 128 { 1 } else { input.run_length()? };
                let colour = palette.get(usize::from(index & 127));
                left = left.checked_sub(length).ok_or(RfbError::BadData)?;
                fill(pixels, *colour.ok_or(RfbError::BadData)?, length);
            }
        }
        _ => return Err(RfbError::BadData),
    }
    Ok(())
}

/// One, two or four bits for each pixel. Every row starts with a new byte.
fn packed(
    input: &mut Input,
    tile: Rect,
    palette: &[Colour],
    pixels: &mut Vec<u8>,
) -> Result<(), RfbError> {
    let bits: usize = match palette.len() {
        2 => 1,
        3 | 4 => 2,
        _ => 4,
    };
    let width = tile.width as usize;
    let row_bytes = (width * bits).div_ceil(8);
    for row in input
        .bytes(row_bytes * tile.height as usize)?
        .chunks_exact(row_bytes)
    {
        for x in 0..width {
            let bit = x * bits;
            let index = row[bit / 8] >> (8 - bits - bit % 8) & ((1 << bits) - 1);
            let colour = palette.get(usize::from(index)).ok_or(RfbError::BadData)?;
            pixels.extend_from_slice(colour);
        }
    }
    Ok(())
}

fn fill(pixels: &mut Vec<u8>, colour: Colour, count: usize) {
    for _ in 0..count {
        pixels.extend_from_slice(&colour);
    }
}
