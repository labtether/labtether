//! Draws a notice into memory: a text and buttons beside it, or below it for a question.

use cosmic_text::{Attrs, Buffer, Color, Family, FontSystem, Metrics, Shaping, SwashCache, Weight};

use super::Answer;

const BACKGROUND: u32 = 0x24_1f22;
const LINE: u32 = 0x5a_4f55;
const TEXT: u32 = 0xf6_f1f3;
const BUTTON: u32 = 0x3d_353a;
const MAIN: u32 = 0xb0_2a55;
const FOCUS: u32 = 0xf6_f1f3;

const FONT_SIZE: f32 = 14.0;
const LINE_HEIGHT: f32 = 20.0;
const PADDING: f32 = 12.0;
const BUTTON_PADDING: f32 = 14.0;
const BUTTON_HEIGHT: f32 = 30.0;
/// A name has 64 letters at the most, which may take more than one line.
const MOST_WIDTH: f32 = 460.0;

pub struct Button {
    pub label: &'static str,
    pub answer: Answer,
    /// Filled with the colour of LabTether.
    pub is_main: bool,
}

/// Where a button is, in pixels.
pub struct Spot {
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    pub answer: Answer,
}

impl Spot {
    pub fn contains(&self, x: f32, y: f32) -> bool {
        (self.x..self.x + self.width).contains(&x) && (self.y..self.y + self.height).contains(&y)
    }
}

pub struct Drawing {
    pub width: u32,
    pub height: u32,
    pixels: Vec<u32>,
    pub spots: Vec<Spot>,
}

impl Drawing {
    /// The window may have another size for a moment.
    pub fn copy_to(&self, out: &mut [u32], width: u32) {
        out.fill(BACKGROUND);
        let rows = self.pixels.chunks_exact(self.width.max(1) as usize);
        for (from, to) in rows.zip(out.chunks_exact_mut(width.max(1) as usize)) {
            let count = from.len().min(to.len());
            to[..count].copy_from_slice(&from[..count]);
        }
    }

    fn fill(&mut self, x: f32, y: f32, width: f32, height: f32, colour: u32) {
        let whole = |at: f32, most: u32| (at.round().max(0.0) as u32).min(most) as usize;
        let across = whole(x, self.width)..whole(x + width, self.width);
        for row in whole(y, self.height)..whole(y + height, self.height) {
            let start = row * self.width as usize;
            self.pixels[start + across.start..start + across.end].fill(colour);
        }
    }

    fn frame(&mut self, spot: (f32, f32, f32, f32), thick: f32, colour: u32) {
        let (x, y, width, height) = spot;
        self.fill(x, y, width, thick, colour);
        self.fill(x, y + height - thick, width, thick, colour);
        self.fill(x, y, thick, height, colour);
        self.fill(x + width - thick, y, thick, height, colour);
    }
}

/// Writes with the fonts of the device.
pub struct Pen {
    fonts: FontSystem,
    letters: SwashCache,
}

struct Words {
    buffer: Buffer,
    width: f32,
    height: f32,
}

impl Pen {
    /// Fails without a font: a question that nobody can read is none.
    pub fn new() -> Result<Self, String> {
        let fonts = FontSystem::new();
        if fonts.db().is_empty() {
            return Err("this device has no fonts".to_owned());
        }
        Ok(Self {
            fonts,
            letters: SwashCache::new(),
        })
    }

    pub fn draw(&mut self, text: &str, buttons: &[Button], chosen: usize, scale: f32) -> Drawing {
        let is_question = buttons.len() > 1;
        let padding = PADDING * scale;
        let words = self.words(text, Weight::NORMAL, scale);
        let labels: Vec<Words> = buttons
            .iter()
            .map(|button| self.words(button.label, Weight::SEMIBOLD, scale))
            .collect();
        let widths: Vec<f32> = labels
            .iter()
            .map(|label| label.width + 2.0 * BUTTON_PADDING * scale)
            .collect();
        let button_height = BUTTON_HEIGHT * scale;
        let row = widths.iter().sum::<f32>() + padding * (widths.len().max(1) - 1) as f32;
        let (width, height) = if is_question {
            let width = words.width.max(row) + 4.0 * padding;
            (width, words.height + button_height + 5.0 * padding)
        } else {
            let height = words.height.max(button_height) + padding;
            (words.width + row + 3.0 * padding, height)
        };
        let (width, height) = (width.ceil() as u32, height.ceil() as u32);
        let mut drawing = Drawing {
            width,
            height,
            pixels: vec![BACKGROUND; (width * height) as usize],
            spots: Vec::new(),
        };
        let (width, height) = (width as f32, height as f32);
        drawing.frame((0.0, 0.0, width, height), scale, LINE);
        let (text_at, mut x, y) = if is_question {
            let below = height - 2.0 * padding - button_height;
            let right = width - 2.0 * padding - row;
            ((2.0 * padding, 2.0 * padding), right, below)
        } else {
            let middle = |length: f32| (height - length) / 2.0;
            let after = words.width + 2.0 * padding;
            (
                (padding, middle(words.height)),
                after,
                middle(button_height),
            )
        };
        self.write(words, text_at, &mut drawing);
        for (index, ((button, label), width)) in buttons.iter().zip(labels).zip(widths).enumerate()
        {
            let colour = if button.is_main { MAIN } else { BUTTON };
            drawing.fill(x, y, width, button_height, colour);
            // Only a question takes the keyboard.
            if is_question && index == chosen {
                drawing.frame((x, y, width, button_height), 2.0 * scale, FOCUS);
            }
            let text_at = (
                x + (width - label.width) / 2.0,
                y + (button_height - label.height) / 2.0,
            );
            self.write(label, text_at, &mut drawing);
            drawing.spots.push(Spot {
                x,
                y,
                width,
                height: button_height,
                answer: button.answer,
            });
            x += width + padding;
        }
        drawing
    }

    fn words(&mut self, text: &str, weight: Weight, scale: f32) -> Words {
        let metrics = Metrics::new(FONT_SIZE * scale, LINE_HEIGHT * scale);
        let mut buffer = Buffer::new(&mut self.fonts, metrics);
        let look = Attrs::new().family(Family::SansSerif).weight(weight);
        buffer.set_size(Some(MOST_WIDTH * scale), None);
        buffer.set_text(text, &look, Shaping::Advanced, None);
        buffer.shape_until_scroll(&mut self.fonts, false);
        let (mut width, mut lines) = (0.0_f32, 0);
        for line in buffer.layout_runs() {
            width = width.max(line.line_w);
            lines += 1;
        }
        Words {
            buffer,
            width: width.ceil(),
            height: lines as f32 * LINE_HEIGHT * scale,
        }
    }

    fn write(&mut self, mut words: Words, (x, y): (f32, f32), on: &mut Drawing) {
        let [_, red, green, blue] = TEXT.to_be_bytes();
        let colour = Color::rgb(red, green, blue);
        let (left, top) = (x.round() as i32, y.round() as i32);
        let put = |x: i32, y: i32, width: u32, height: u32, colour: Color| {
            for (x, y) in (0..height as i32)
                .flat_map(|down| (0..width as i32).map(move |across| (x + across, y + down)))
            {
                let (x, y) = (left + x, top + y);
                if (0..on.width as i32).contains(&x) && (0..on.height as i32).contains(&y) {
                    let at = &mut on.pixels[y as usize * on.width as usize + x as usize];
                    *at = mix(*at, colour);
                }
            }
        };
        words
            .buffer
            .draw(&mut self.fonts, &mut self.letters, colour, put);
    }
}

fn mix(under: u32, over: Color) -> u32 {
    let cover = u32::from(over.a());
    let [_, red, green, blue] = under.to_be_bytes();
    let part = |under: u8, over: u8| {
        ((u32::from(over) * cover + u32::from(under) * (255 - cover)) / 255) as u8
    };
    let (red, green, blue) = (
        part(red, over.r()),
        part(green, over.g()),
        part(blue, over.b()),
    );
    u32::from_be_bytes([0, red, green, blue])
}
