//! The viewer's side: signs in, asks for changes and draws them on a [`Screen`].

use crate::extension::{ANY_TEXT, POINTER_KIND, PointerKind};
use crate::keyboard::KeyPress;
use crate::reader::{Reader, be16, be32};
use crate::screen::{Rect, Screen};
use crate::zrle::Zrle;
use crate::{MAX_CLIPBOARD_BYTES, RfbError, encoding, from_latin1, from_viewer, latin1};

mod sign_in;

pub(crate) use sign_in::MAX_TEXT_BYTES;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// No key, click or text goes to the device.
    ViewOnly,
    Control,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// The device answered. It may still ask somebody there before it goes on.
    Greeted,
    /// Signed in. The picture follows.
    Ready { name: String },
    /// The screen has a new size. Everything on it is sent again.
    Resized,
    /// All of one update is on the screen.
    Updated,
    /// Where each monitor lies on the screen.
    Screens(Vec<Rect>),
    /// What the pointer on the device looks like from now on.
    Pointer(PointerKind),
    /// Text that was copied on the device.
    Clipboard(String),
}

/// Why text cannot go to the clipboard of the device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextProblem {
    TooLong,
    /// VNC knows only Latin-1.
    Letters,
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
    /// The part of the screen that the person looks at. `None` is all of it.
    view: Option<Rect>,
    any_text: bool,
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
            view: None,
            any_text: false,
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

    /// Looks at one part of the screen from now on, or at all of it, and asks for that part.
    /// The rest is not sent any more.
    pub fn look_at(&mut self, view: Option<Rect>) {
        self.view = view;
        self.ask(false);
    }

    /// Puts text on the clipboard of the device.
    pub fn send_clipboard(&mut self, text: &str) -> Result<(), TextProblem> {
        let text = if self.any_text {
            text.replace("\r\n", "\n").into_bytes()
        } else {
            latin1(text).ok_or(TextProblem::Letters)?
        };
        if text.len() > MAX_CLIPBOARD_BYTES {
            return Err(TextProblem::TooLong);
        }
        if self.mode == Mode::Control {
            self.output
                .extend_from_slice(&[from_viewer::CUT_TEXT, 0, 0, 0]);
            self.output
                .extend_from_slice(&(text.len() as u32).to_be_bytes());
            self.output.extend_from_slice(&text);
        }
        Ok(())
    }

    /// Does one step. `false` when it needs more bytes for it.
    fn advance(&mut self, events: &mut Vec<Event>) -> Result<bool, RfbError> {
        match &mut self.step {
            Step::Version => self.version(events),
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
            encoding::SCREENS,
            ANY_TEXT,
        ];
        if self.mode == Mode::Control {
            // The person's own pointer is the pointer. Without this the server draws a second
            // one that follows late. A person who only watches does see the one on the device.
            encodings.push(encoding::CURSOR);
            encodings.push(POINTER_KIND);
        }
        self.output
            .extend_from_slice(&[from_viewer::SET_ENCODINGS, 0, 0, encodings.len() as u8]);
        for encoding in encodings {
            self.output.extend_from_slice(&encoding.to_be_bytes());
        }
    }

    fn ask(&mut self, only_changes: bool) {
        let whole = self.screen.whole();
        let view = self.view.map_or(whole, |view| view.overlap(whole));
        let view = if view.is_empty() { whole } else { view };
        self.output
            .extend_from_slice(&[from_viewer::UPDATE_REQUEST, u8::from(only_changes)]);
        for number in [view.x, view.y, view.width, view.height] {
            self.output
                .extend_from_slice(&(number as u16).to_be_bytes());
        }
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
                    let text = &text[8..];
                    events.push(Event::Clipboard(if self.any_text {
                        String::from_utf8_lossy(text).into_owned()
                    } else {
                        from_latin1(text)
                    }));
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
                self.resize(rect, events)?;
                self.step = next;
            }
            encoding::SCREENS => {
                const SCREEN: usize = 16;
                let Some(count) = self.input.peek(HEAD + 1).map(|start| start[HEAD]) else {
                    return Ok(false);
                };
                let length = HEAD + 4 + usize::from(count) * SCREEN;
                let Some(all) = self.input.take(length) else {
                    return Ok(false);
                };
                let screens = all[HEAD + 4..].as_chunks::<SCREEN>().0;
                let two = |bytes: &[u8], at| u32::from(be16(bytes, at));
                let screens = screens.iter().map(|screen| Rect {
                    x: two(screen, 4),
                    y: two(screen, 6),
                    width: two(screen, 8),
                    height: two(screen, 10),
                });
                let screens: Vec<Rect> = screens.collect();
                if (rect.width, rect.height) != (self.screen.width(), self.screen.height()) {
                    self.resize(rect, events)?;
                }
                let on_screen = |screen: &Rect| !screen.is_empty() && self.screen.contains(*screen);
                let screens = screens.into_iter().filter(on_screen).collect();
                events.push(Event::Screens(screens));
                self.step = next;
            }
            ANY_TEXT => {
                self.input.skip(HEAD);
                self.any_text = true;
                self.step = next;
            }
            POINTER_KIND => {
                self.input.skip(HEAD);
                events.push(Event::Pointer(PointerKind::of(rect.x)));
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

    /// The screen has a new size and is asked for again, all of it.
    fn resize(&mut self, size: Rect, events: &mut Vec<Event>) -> Result<(), RfbError> {
        self.screen.resize(size.width, size.height)?;
        self.view = None;
        self.ask(false);
        events.push(Event::Resized);
        Ok(())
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
