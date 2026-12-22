//! The viewer's side: signs in, asks for changes and draws them on a [`Screen`].

use crate::keyboard::KeyPress;
use crate::password::{self, CHALLENGE_BYTES};
use crate::reader::{Reader, be16, be32};
use crate::screen::{Rect, Screen};
use crate::zrle::Zrle;
use crate::{
    MAX_CLIPBOARD_BYTES, RfbError, VERSION_3_7, VERSION_3_8, VERSION_BYTES, from_viewer, security,
};

/// The longest text a screen server says about itself.
pub(crate) const MAX_TEXT_BYTES: usize = 4 * 1024;
const MAX_REASON_CHARS: usize = 200;

pub(crate) mod encoding {
    pub const RAW: i32 = 0;
    pub const COPY_RECT: i32 = 1;
    pub const ZRLE: i32 = 16;
    /// The screen has a new size.
    pub const DESKTOP_SIZE: i32 = -223;
    /// The shape of the pointer, sent apart from the picture.
    pub const CURSOR: i32 = -239;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// No key, click or text goes to the device.
    ViewOnly,
    Control,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// Signed in. The picture follows.
    Ready { name: String },
    /// The screen has a new size. Everything on it is sent again.
    Resized,
    /// All of one update is on the screen.
    Updated,
    /// Text that was copied on the device.
    Clipboard(String),
}

enum Step {
    Version,
    SignIns,
    /// Why the server has no way to sign in.
    Refusal,
    Challenge,
    SignInResult,
    Description,
    Message,
    /// So many parts of an update are still to come.
    Parts(u16),
    Raw {
        rect: Rect,
        parts: u16,
    },
    /// Bytes to leave out, and what comes after them.
    Skip(usize, Box<Step>),
}

pub struct Client {
    mode: Mode,
    password: Option<String>,
    step: Step,
    input: Reader,
    output: Vec<u8>,
    speaks_3_8: bool,
    zrle: Zrle,
    screen: Screen,
}

impl Client {
    /// An empty password is no password.
    pub fn new(mode: Mode, password: Option<String>) -> Self {
        Self {
            mode,
            password: password.filter(|password| !password.is_empty()),
            step: Step::Version,
            input: Reader::default(),
            output: Vec::new(),
            speaks_3_8: true,
            zrle: Zrle::new(),
            screen: Screen::default(),
        }
    }

    /// Shows a recording that [`crate::PictureOnly`] made. Nobody reads the answers.
    pub fn replay() -> Self {
        Self {
            step: Step::Description,
            ..Self::new(Mode::ViewOnly, None)
        }
    }

    pub fn screen(&self) -> &Screen {
        &self.screen
    }

    pub fn screen_mut(&mut self) -> &mut Screen {
        &mut self.screen
    }

    /// What has to go to the screen server.
    pub fn take_output(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.output)
    }

    /// Reads what the screen server sent. After an error the connection is of no more use.
    pub fn receive(&mut self, bytes: &[u8]) -> Result<Vec<Event>, RfbError> {
        self.input.push(bytes);
        let mut events = Vec::new();
        while self.advance(&mut events)? {}
        Ok(events)
    }

    /// Asks for what changed since the last update. The server answers when something did.
    pub fn ask_for_changes(&mut self) {
        self.ask(true);
    }

    pub fn press(&mut self, key: KeyPress) {
        if self.mode == Mode::ViewOnly {
            return;
        }
        self.output
            .extend_from_slice(&[from_viewer::KEY, u8::from(key.down), 0, 0]);
        self.output.extend_from_slice(&key.keysym.to_be_bytes());
    }

    /// `buttons` has one bit for each: left, middle, right, wheel up, down, left and right.
    pub fn point(&mut self, buttons: u8, x: u32, y: u32) {
        if self.mode == Mode::ViewOnly || self.screen.width() == 0 {
            return;
        }
        let x = x.min(self.screen.width() - 1) as u16;
        let y = y.min(self.screen.height() - 1) as u16;
        self.output
            .extend_from_slice(&[from_viewer::POINTER, buttons]);
        self.output.extend_from_slice(&x.to_be_bytes());
        self.output.extend_from_slice(&y.to_be_bytes());
    }

    /// Puts text on the clipboard of the device. It is in the form that [`latin1`] gives.
    pub fn send_clipboard(&mut self, text: &[u8]) {
        if self.mode == Mode::ViewOnly || text.len() > MAX_CLIPBOARD_BYTES {
            return;
        }
        self.output
            .extend_from_slice(&[from_viewer::CUT_TEXT, 0, 0, 0]);
        self.output
            .extend_from_slice(&(text.len() as u32).to_be_bytes());
        self.output.extend_from_slice(text);
    }

    /// Does one step. `false` when it needs more bytes for it.
    fn advance(&mut self, events: &mut Vec<Event>) -> Result<bool, RfbError> {
        match &mut self.step {
            Step::Version => self.version(),
            Step::SignIns => self.sign_ins(),
            Step::Refusal => self.refusal(),
            Step::Challenge => self.challenge(),
            Step::SignInResult => self.sign_in_result(),
            Step::Description => self.description(events),
            Step::Message => self.message(events),
            Step::Parts(0) => {
                self.step = Step::Message;
                events.push(Event::Updated);
                Ok(true)
            }
            Step::Parts(left) => {
                let left = *left - 1;
                self.part(left, events)
            }
            Step::Raw { rect, parts } => {
                let (rect, parts) = (*rect, *parts);
                self.raw(rect, parts)
            }
            Step::Skip(left, next) => {
                *left -= self.input.skip(*left);
                if *left > 0 {
                    return Ok(false);
                }
                self.step = std::mem::replace(next, Step::Message);
                Ok(true)
            }
        }
    }

    fn version(&mut self) -> Result<bool, RfbError> {
        let start = self.input.waiting();
        let known = start.len().min(4);
        if start[..known] != b"RFB "[..known] {
            return Err(RfbError::NotRfb);
        }
        let Some(version) = self.input.take(VERSION_BYTES) else {
            return Ok(false);
        };
        let number = |part: &[u8]| std::str::from_utf8(part).ok()?.parse::<u32>().ok();
        let (Some(major), Some(minor)) = (number(&version[4..7]), number(&version[8..11])) else {
            return Err(RfbError::NotRfb);
        };
        if (major, minor) < (3, 7) {
            return Err(RfbError::TooOld);
        }
        self.speaks_3_8 = (major, minor) >= (3, 8);
        let answer = if self.speaks_3_8 {
            VERSION_3_8
        } else {
            VERSION_3_7
        };
        self.output.extend_from_slice(answer);
        self.step = Step::SignIns;
        Ok(true)
    }

    fn sign_ins(&mut self) -> Result<bool, RfbError> {
        let Some(count) = self.input.peek(1).map(|bytes| usize::from(bytes[0])) else {
            return Ok(false);
        };
        let Some(offered) = self.input.take(1 + count) else {
            return Ok(false);
        };
        let has = |kind| offered[1..].contains(&kind);
        // Without a password when the server allows that, so that nobody is asked for nothing.
        let (choice, next) = if count == 0 {
            self.step = Step::Refusal;
            return Ok(true);
        } else if has(security::NONE) {
            (security::NONE, Step::SignInResult)
        } else if !has(security::VNC_PASSWORD) {
            return Err(RfbError::UnknownSignIn);
        } else if self.password.is_none() {
            return Err(RfbError::PasswordNeeded);
        } else {
            (security::VNC_PASSWORD, Step::Challenge)
        };
        self.output.push(choice);
        self.step = next;
        if choice == security::NONE {
            self.password = None;
            if !self.speaks_3_8 {
                self.signed_in();
            }
        }
        Ok(true)
    }

    fn refusal(&mut self) -> Result<bool, RfbError> {
        let Some(length) = self.input.peek(4).map(|bytes| be32(bytes, 0) as usize) else {
            return Ok(false);
        };
        let Some(reason) = self.input.peek(4 + length.min(MAX_TEXT_BYTES)) else {
            return Ok(false);
        };
        let reason: String = from_latin1(&reason[4..])
            .chars()
            .filter(|letter| !letter.is_control())
            .take(MAX_REASON_CHARS)
            .collect();
        Err(RfbError::Refused(reason))
    }

    fn challenge(&mut self) -> Result<bool, RfbError> {
        let Some(challenge) = self.input.take(CHALLENGE_BYTES) else {
            return Ok(false);
        };
        let password = self.password.as_deref().unwrap_or_default();
        self.output
            .extend_from_slice(&password::answer(password, challenge));
        self.step = Step::SignInResult;
        Ok(true)
    }

    fn sign_in_result(&mut self) -> Result<bool, RfbError> {
        let Some(result) = self.input.take(4).map(|bytes| be32(bytes, 0)) else {
            return Ok(false);
        };
        if result == 0 {
            self.signed_in();
            return Ok(true);
        }
        if self.password.is_some() {
            return Err(RfbError::WrongPassword);
        }
        if !self.speaks_3_8 {
            return Err(RfbError::Refused("no reason given".to_owned()));
        }
        self.step = Step::Refusal;
        Ok(true)
    }

    fn signed_in(&mut self) {
        self.password = None;
        // Leave other viewers of the same screen connected.
        self.output.push(1);
        self.step = Step::Description;
    }

    fn description(&mut self, events: &mut Vec<Event>) -> Result<bool, RfbError> {
        const FIXED: usize = 24;
        let Some(start) = self.input.peek(FIXED) else {
            return Ok(false);
        };
        let (width, height) = (be16(start, 0), be16(start, 2));
        let name = be32(start, 20) as usize;
        if name > MAX_TEXT_BYTES {
            return Err(RfbError::BadData);
        }
        let Some(all) = self.input.take(FIXED + name) else {
            return Ok(false);
        };
        let name = String::from_utf8_lossy(&all[FIXED..]).into_owned();
        self.screen.resize(u32::from(width), u32::from(height))?;
        self.set_format();
        self.set_encodings();
        self.ask(false);
        self.step = Step::Message;
        events.push(Event::Ready { name });
        Ok(true)
    }

    fn set_format(&mut self) {
        // 32 bits, 24 of them used, little end first: blue, green, red, nothing.
        self.output.extend_from_slice(&[
            from_viewer::SET_PIXEL_FORMAT,
            0,
            0,
            0,
            32,
            24,
            0,
            1,
            0,
            255,
            0,
            255,
            0,
            255,
            16,
            8,
            0,
            0,
            0,
            0,
        ]);
    }

    fn set_encodings(&mut self) {
        let mut encodings = vec![
            encoding::COPY_RECT,
            encoding::ZRLE,
            encoding::RAW,
            encoding::DESKTOP_SIZE,
        ];
        if self.mode == Mode::Control {
            // The person's own pointer is the pointer. Without this the server draws a second
            // one that follows late. A person who only watches does see the one on the device.
            encodings.push(encoding::CURSOR);
        }
        self.output
            .extend_from_slice(&[from_viewer::SET_ENCODINGS, 0, 0, encodings.len() as u8]);
        for encoding in encodings {
            self.output.extend_from_slice(&encoding.to_be_bytes());
        }
    }

    fn ask(&mut self, only_changes: bool) {
        let (width, height) = (self.screen.width() as u16, self.screen.height() as u16);
        self.output.extend_from_slice(&[
            from_viewer::UPDATE_REQUEST,
            u8::from(only_changes),
            0,
            0,
            0,
            0,
        ]);
        self.output.extend_from_slice(&width.to_be_bytes());
        self.output.extend_from_slice(&height.to_be_bytes());
    }

    fn message(&mut self, events: &mut Vec<Event>) -> Result<bool, RfbError> {
        let Some(kind) = self.input.peek(1).map(|bytes| bytes[0]) else {
            return Ok(false);
        };
        match kind {
            0 => {
                let Some(start) = self.input.take(4) else {
                    return Ok(false);
                };
                self.step = Step::Parts(be16(start, 2));
            }
            // New colours, for screens with a palette. This app asked for full colours.
            1 => {
                let Some(start) = self.input.take(6) else {
                    return Ok(false);
                };
                let colours = usize::from(be16(start, 4)) * 6;
                self.skip(colours, Step::Message);
            }
            // A sound.
            2 => {
                self.input.skip(1);
            }
            3 => {
                let Some(length) = self.input.peek(8).map(|start| be32(start, 4) as usize) else {
                    return Ok(false);
                };
                if length > MAX_CLIPBOARD_BYTES {
                    self.input.skip(8);
                    self.skip(length, Step::Message);
                } else {
                    let Some(text) = self.input.take(8 + length) else {
                        return Ok(false);
                    };
                    events.push(Event::Clipboard(from_latin1(&text[8..])));
                }
            }
            _ => return Err(RfbError::BadData),
        }
        Ok(true)
    }

    fn skip(&mut self, count: usize, next: Step) {
        self.step = Step::Skip(count, Box::new(next));
    }

    /// Reads one part of an update, after which `left` more follow.
    fn part(&mut self, left: u16, events: &mut Vec<Event>) -> Result<bool, RfbError> {
        const HEAD: usize = 12;
        let Some(head) = self.input.peek(HEAD) else {
            return Ok(false);
        };
        let rect = Rect {
            x: u32::from(be16(head, 0)),
            y: u32::from(be16(head, 2)),
            width: u32::from(be16(head, 4)),
            height: u32::from(be16(head, 6)),
        };
        let encoding = be32(head, 8) as i32;
        let on_screen = self.screen.contains(rect);
        let next = Step::Parts(left);
        match encoding {
            encoding::DESKTOP_SIZE => {
                self.input.skip(HEAD);
                self.screen.resize(rect.width, rect.height)?;
                self.ask(false);
                events.push(Event::Resized);
                self.step = next;
            }
            encoding::CURSOR => {
                self.input.skip(HEAD);
                let mask = rect.width.div_ceil(8) as usize * rect.height as usize;
                let shape = rect.width as usize * rect.height as usize * 4;
                self.skip(shape + mask, next);
            }
            encoding::RAW if on_screen => {
                self.input.skip(HEAD);
                self.step = Step::Raw { rect, parts: left };
            }
            encoding::COPY_RECT if on_screen => {
                let Some(all) = self.input.take(HEAD + 4) else {
                    return Ok(false);
                };
                let (x, y) = (u32::from(be16(all, HEAD)), u32::from(be16(all, HEAD + 2)));
                if !self.screen.contains(Rect { x, y, ..rect }) {
                    return Err(RfbError::BadData);
                }
                self.screen.copy(x, y, rect);
                self.step = next;
            }
            encoding::ZRLE if on_screen => {
                let Some(start) = self.input.peek(HEAD + 4) else {
                    return Ok(false);
                };
                let length = be32(start, HEAD) as usize;
                if length > Zrle::most_bytes(rect) {
                    return Err(RfbError::BadData);
                }
                let Some(all) = self.input.take(HEAD + 4 + length) else {
                    return Ok(false);
                };
                self.zrle.draw(&all[HEAD + 4..], rect, &mut self.screen)?;
                self.step = next;
            }
            _ => return Err(RfbError::BadData),
        }
        Ok(true)
    }

    /// Draws the rows that are there, so that a large picture does not wait in memory.
    fn raw(&mut self, rect: Rect, parts: u16) -> Result<bool, RfbError> {
        let row_bytes = rect.width as usize * 4;
        if rect.is_empty() {
            self.step = Step::Parts(parts);
            return Ok(true);
        }
        let rows = (self.input.waiting().len() / row_bytes).min(rect.height as usize);
        let Some(bytes) = self.input.take(rows * row_bytes).filter(|_| rows > 0) else {
            return Ok(false);
        };
        let mut pixels = bytes.to_vec();
        for [_, _, _, unused] in pixels.as_chunks_mut::<4>().0 {
            *unused = 255;
        }
        let rows = rows as u32;
        let ready = Rect {
            height: rows,
            ..rect
        };
        self.screen.put(ready, &pixels);
        let rest = Rect {
            y: rect.y + rows,
            height: rect.height - rows,
            ..rect
        };
        self.step = if rest.is_empty() {
            Step::Parts(parts)
        } else {
            Step::Raw { rect: rest, parts }
        };
        Ok(true)
    }
}

/// VNC sends text as Latin-1, where each byte is the character with that number.
fn from_latin1(bytes: &[u8]) -> String {
    bytes.iter().copied().map(char::from).collect()
}

/// Text in the form that VNC sends. `None` when a character does not exist there.
pub fn latin1(text: &str) -> Option<Vec<u8>> {
    let lines = text.replace("\r\n", "\n");
    lines
        .chars()
        .map(|letter| u8::try_from(u32::from(letter)).ok())
        .collect()
}
