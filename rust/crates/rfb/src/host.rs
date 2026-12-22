//! The device's side, for an agent that shows the screen itself: [`Host`] reads what the viewer
//! sends and [`Painter`] writes the picture. They are apart so that a click does not wait for
//! a picture.

use crate::canvas::Canvas;
use crate::extension::{ANY_TEXT, POINTER_KIND, PointerKind};
use crate::keyboard::KeyPress;
use crate::reader::{Reader, be16, be32};
use crate::zrle_write::ZrleWriter;
use crate::{
    MAX_CLIPBOARD_BYTES, Mode, Rect, RfbError, VERSION_3_7, VERSION_3_8, VERSION_BYTES, encoding,
    from_latin1, from_viewer, latin1, security,
};

/// The first word of a device. The viewer answers when it reads it, so it may come long before
/// somebody at the device agrees.
pub const GREETING: &[u8] = VERSION_3_8;

const MAX_ENCODINGS: usize = 64;

/// What the viewer wants.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Wish {
    /// The next picture of `area`: all of it, or when something changed there.
    Picture {
        area: Rect,
        only_changes: bool,
        takes: Takes,
    },
    Press(KeyPress),
    /// One bit for each button: left, middle, right, wheel up, down, left and right.
    Point {
        buttons: u8,
        x: u32,
        y: u32,
    },
    Clipboard(String),
}

/// What the viewer can read.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Takes {
    pub any_text: bool,
    pub pointer_kind: bool,
    /// The viewer shows a pointer of its own.
    own_pointer: bool,
    size: bool,
    screens: bool,
    red_first: bool,
}

impl Takes {
    /// Whether the pointer of the device belongs into the picture.
    pub const fn needs_pointer(self) -> bool {
        !self.own_pointer && !self.pointer_kind
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Step {
    Version,
    SignIn,
    Share,
    Messages,
}

pub struct Host {
    mode: Mode,
    size: (u32, u32),
    name: String,
    step: Step,
    speaks_3_8: bool,
    input: Reader,
    output: Vec<u8>,
    takes: Takes,
}

impl Host {
    /// The viewer has [`GREETING`] already. `size` is the one of the whole screen.
    pub fn new(mode: Mode, size: (u32, u32), name: &str) -> Self {
        Self {
            mode,
            size,
            name: name.to_owned(),
            step: Step::Version,
            speaks_3_8: true,
            input: Reader::default(),
            output: Vec::new(),
            takes: Takes::default(),
        }
    }

    /// What has to go to the viewer.
    pub fn take_output(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.output)
    }

    /// Reads what the viewer sent. After an error the connection is of no more use. Of a person
    /// who may only watch it gives no key, click or text.
    pub fn receive(&mut self, bytes: &[u8]) -> Result<Vec<Wish>, RfbError> {
        self.input.push(bytes);
        let mut wishes = Vec::new();
        while self.advance(&mut wishes)? {}
        if self.mode == Mode::ViewOnly {
            wishes.retain(|wish| matches!(wish, Wish::Picture { .. }));
        }
        Ok(wishes)
    }

    fn advance(&mut self, wishes: &mut Vec<Wish>) -> Result<bool, RfbError> {
        match self.step {
            Step::Version => {
                let Some(version) = self.input.take(VERSION_BYTES) else {
                    return Ok(false);
                };
                self.speaks_3_8 = version == VERSION_3_8;
                if !self.speaks_3_8 && version != VERSION_3_7 {
                    return Err(RfbError::BadData);
                }
                // The Hub and the person at the device checked who this is.
                self.output.extend_from_slice(&[1, security::NONE]);
                self.step = Step::SignIn;
            }
            Step::SignIn => {
                let Some(kind) = self.input.take(1).map(|bytes| bytes[0]) else {
                    return Ok(false);
                };
                if kind != security::NONE {
                    return Err(RfbError::BadData);
                }
                if self.speaks_3_8 {
                    self.output.extend_from_slice(&[0; 4]);
                }
                self.step = Step::Share;
            }
            Step::Share => {
                if self.input.take(1).is_none() {
                    return Ok(false);
                }
                self.describe();
                self.step = Step::Messages;
            }
            Step::Messages => return self.message(wishes),
        }
        Ok(true)
    }

    fn describe(&mut self) {
        let (width, height) = self.size;
        self.output.extend_from_slice(&(width as u16).to_be_bytes());
        self.output
            .extend_from_slice(&(height as u16).to_be_bytes());
        // 32 bits, 24 of them used, little end first: blue, green, red, nothing.
        self.output
            .extend_from_slice(&[32, 24, 0, 1, 0, 255, 0, 255, 0, 255, 16, 8, 0, 0, 0, 0]);
        self.output
            .extend_from_slice(&(self.name.len() as u32).to_be_bytes());
        self.output.extend_from_slice(self.name.as_bytes());
    }

    fn message(&mut self, wishes: &mut Vec<Wish>) -> Result<bool, RfbError> {
        let Some(&kind) = self.input.waiting().first() else {
            return Ok(false);
        };
        let length = match kind {
            from_viewer::SET_PIXEL_FORMAT => 20,
            from_viewer::UPDATE_REQUEST => 10,
            from_viewer::KEY => 8,
            from_viewer::POINTER => 6,
            from_viewer::SET_ENCODINGS => match self.input.peek(4).map(|start| be16(start, 2)) {
                None => return Ok(false),
                Some(count) if usize::from(count) > MAX_ENCODINGS => return Err(RfbError::BadData),
                Some(count) => 4 + 4 * usize::from(count),
            },
            from_viewer::CUT_TEXT => match self.input.peek(8).map(|start| be32(start, 4)) {
                None => return Ok(false),
                Some(count) if count as usize > MAX_CLIPBOARD_BYTES => {
                    return Err(RfbError::BadData);
                }
                Some(count) => 8 + count as usize,
            },
            _ => return Err(RfbError::BadData),
        };
        let Some(message) = self.input.take(length) else {
            return Ok(false);
        };
        let two = |at: usize| u32::from(be16(message, at));
        match kind {
            from_viewer::SET_PIXEL_FORMAT => {
                self.takes.red_first = red_first(&message[4..])?;
            }
            from_viewer::SET_ENCODINGS => {
                let offered = message[4..].as_chunks::<4>().0;
                let offered: Vec<i32> = offered.iter().map(|it| i32::from_be_bytes(*it)).collect();
                // The one way of sending pixels that this side knows.
                if !offered.contains(&encoding::ZRLE) {
                    return Err(RfbError::BadData);
                }
                self.takes = Takes {
                    any_text: offered.contains(&ANY_TEXT),
                    pointer_kind: offered.contains(&POINTER_KIND),
                    own_pointer: offered.contains(&encoding::CURSOR),
                    size: offered.contains(&encoding::DESKTOP_SIZE),
                    screens: offered.contains(&encoding::SCREENS),
                    ..self.takes
                };
            }
            from_viewer::UPDATE_REQUEST => wishes.push(Wish::Picture {
                only_changes: message[1] != 0,
                area: Rect {
                    x: two(2),
                    y: two(4),
                    width: two(6),
                    height: two(8),
                },
                takes: self.takes,
            }),
            from_viewer::KEY => wishes.push(Wish::Press(KeyPress {
                down: message[1] != 0,
                keysym: be32(message, 4),
            })),
            from_viewer::POINTER => wishes.push(Wish::Point {
                buttons: message[1],
                x: two(2),
                y: two(4),
            }),
            _ if self.takes.any_text => {
                // Not text at all is no reason to end the connection.
                if let Ok(text) = std::str::from_utf8(&message[8..]) {
                    wishes.push(Wish::Clipboard(text.to_owned()));
                }
            }
            _ => wishes.push(Wish::Clipboard(from_latin1(&message[8..]))),
        }
        Ok(true)
    }
}

/// Reads a pixel format. Only the two that viewers use are known.
fn red_first(format: &[u8]) -> Result<bool, RfbError> {
    let is_known = format[..10] == [32, 24, 0, 1, 0, 255, 0, 255, 0, 255];
    match (is_known, &format[10..13]) {
        (true, [16, 8, 0]) => Ok(false),
        (true, [0, 8, 16]) => Ok(true),
        _ => Err(RfbError::BadData),
    }
}

/// Writes updates. One for each viewer, because each has a zlib stream of its own.
pub struct Painter {
    zrle: ZrleWriter,
    /// The viewer knows that the clipboard takes any text.
    said_any_text: bool,
    pointer: Option<PointerKind>,
    /// The size and the screens that the viewer knows.
    size: (u32, u32),
    screens: Vec<Rect>,
}

impl Painter {
    /// `size` is the one that the viewer got from [`Host`].
    pub fn new(size: (u32, u32)) -> Self {
        Self {
            zrle: ZrleWriter::new(),
            said_any_text: false,
            pointer: None,
            size,
            screens: Vec::new(),
        }
    }

    /// Everything that the viewer does not know yet, or nothing when it knows it all.
    /// `screens` are the monitors on the canvas.
    pub fn update(
        &mut self,
        canvas: &mut Canvas,
        area: Rect,
        screens: &[Rect],
        pointer: PointerKind,
        takes: Takes,
    ) -> Option<Vec<u8>> {
        let mut out = vec![0; 4];
        let mut parts = 0_u16;
        let mut part = |out: &mut Vec<u8>, rect: Rect, encoding: i32| {
            for number in [rect.x, rect.y, rect.width, rect.height] {
                out.extend_from_slice(&(number as u16).to_be_bytes());
            }
            out.extend_from_slice(&encoding.to_be_bytes());
            parts += 1;
        };
        let nothing = |x: u32| Rect {
            x,
            y: 0,
            width: 0,
            height: 0,
        };
        if takes.any_text && !std::mem::replace(&mut self.said_any_text, true) {
            part(&mut out, nothing(0), ANY_TEXT);
        }
        if takes.pointer_kind && self.pointer != Some(pointer) {
            self.pointer = Some(pointer);
            part(&mut out, nothing(pointer.number().into()), POINTER_KIND);
        }
        let size = (canvas.width(), canvas.height());
        let is_resized = std::mem::replace(&mut self.size, size) != size;
        if takes.screens && (is_resized || self.screens != screens) {
            self.screens = screens.to_vec();
            part(&mut out, canvas.whole(), encoding::SCREENS);
            write_screens(screens, &mut out);
        } else if is_resized && takes.size {
            part(&mut out, canvas.whole(), encoding::DESKTOP_SIZE);
        }
        // After a new size the viewer asks for everything again.
        if !is_resized {
            for rect in canvas.take_changed(area) {
                part(&mut out, rect, encoding::ZRLE);
                self.zrle.write(canvas, rect, takes.red_first, &mut out);
            }
        }
        out[2..4].copy_from_slice(&parts.to_be_bytes());
        (parts > 0).then_some(out)
    }
}

fn write_screens(screens: &[Rect], out: &mut Vec<u8>) {
    let screens = &screens[..screens.len().min(usize::from(u8::MAX))];
    out.extend_from_slice(&[screens.len() as u8, 0, 0, 0]);
    for (number, screen) in screens.iter().enumerate() {
        out.extend_from_slice(&(number as u32).to_be_bytes());
        for number in [screen.x, screen.y, screen.width, screen.height] {
            out.extend_from_slice(&(number as u16).to_be_bytes());
        }
        out.extend_from_slice(&[0; 4]);
    }
}

/// Text that was copied on the device, for the viewer. `None` when the viewer cannot read it
/// or it is too long.
pub fn copied_text(text: &str, takes: Takes) -> Option<Vec<u8>> {
    let text = if takes.any_text {
        text.replace("\r\n", "\n").into_bytes()
    } else {
        latin1(text)?
    };
    if text.len() > MAX_CLIPBOARD_BYTES {
        return None;
    }
    let mut out = vec![3, 0, 0, 0];
    out.extend_from_slice(&(text.len() as u32).to_be_bytes());
    out.extend_from_slice(&text);
    Some(out)
}
