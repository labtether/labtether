//! Types and clicks. Windows takes a character as it is, whatever keyboard the device has. Only
//! shortcuts need the key that has the character.

use labtether_agent_windows_sys::input::{self, Button};
use labtether_agent_windows_sys::screen;
use labtether_rfb::KeyPress;

use crate::source::Hands;

const CONTROL: u16 = 0x11;
const ALT: u16 = 0x12;
const WINDOWS: u16 = 0x5b;
/// The place of the pointer, whatever the size of the desktop is.
const FARTHEST: i64 = 65_535;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Key {
    Number { number: u16, extended: bool },
    Letter(char),
}

impl Key {
    fn press(self, down: bool) {
        match self {
            Self::Number { number, extended } => input::key(number, extended, down),
            Self::Letter(letter) => input::character(letter, down),
        }
    }
}

#[derive(Default)]
pub struct Input {
    down: Vec<(u32, Key)>,
    buttons: u8,
}

impl Input {
    /// With one of these held, a character is a shortcut and not text.
    fn is_shortcut(&self) -> bool {
        self.down.iter().any(|(_, key)| {
            matches!(key, Key::Number { number, .. } if [CONTROL, ALT, WINDOWS].contains(number))
        })
    }

    fn find(&self, press: KeyPress) -> Option<Key> {
        let Some(letter) = press.letter() else {
            let (number, extended) = named(press.keysym)?;
            return Some(Key::Number { number, extended });
        };
        let key = self.is_shortcut().then(|| input::key_for(letter)).flatten();
        Some(key.map_or(Key::Letter(letter), |number| Key::Number {
            number,
            extended: false,
        }))
    }
}

impl Hands for Input {
    fn press(&mut self, press: KeyPress) {
        let before = self.down.iter().position(|(down, _)| *down == press.keysym);
        match (before, press.down) {
            // Held down, so it comes again.
            (Some(index), true) => self.down[index].1.press(true),
            (Some(index), false) => self.down.swap_remove(index).1.press(false),
            (None, true) => {
                if let Some(key) = self.find(press) {
                    key.press(true);
                    self.down.push((press.keysym, key));
                }
            }
            (None, false) => {}
        }
    }

    fn point(&mut self, buttons: u8, x: u32, y: u32) {
        move_to(x, y);
        let is_new = |bit: u8| (buttons ^ self.buttons) >> bit & 1 == 1;
        let is_down = |bit: u8| buttons >> bit & 1 == 1;
        for (bit, button) in [(0, Button::Left), (1, Button::Middle), (2, Button::Right)] {
            if is_new(bit) {
                input::button(button, is_down(bit));
            }
        }
        for (bit, up, across) in [(3, 1, 0), (4, -1, 0), (5, 0, -1), (6, 0, 1)] {
            if is_new(bit) && is_down(bit) {
                input::wheel(up, across);
            }
        }
        self.buttons = buttons;
    }
}

impl Drop for Input {
    fn drop(&mut self) {
        for (_, key) in std::mem::take(&mut self.down) {
            key.press(false);
        }
        for (bit, button) in [(0, Button::Left), (1, Button::Middle), (2, Button::Right)] {
            if self.buttons >> bit & 1 == 1 {
                input::button(button, false);
            }
        }
    }
}

fn move_to(x: u32, y: u32) {
    let monitors = screen::monitors().unwrap_or_default();
    let length = |start: fn(&screen::Monitor) -> i32, end: fn(&screen::Monitor) -> i32| {
        let start = monitors.iter().map(start).min().unwrap_or_default();
        let end = monitors.iter().map(end).max().unwrap_or_default();
        i64::from(end) - i64::from(start)
    };
    // The middle of the pixel, because Windows rounds down.
    let part = |at: u32, length: i64| {
        let part = (i64::from(at) * 2 + 1) * (FARTHEST + 1) / (length.max(1) * 2);
        part.min(FARTHEST) as i32
    };
    let across = part(x, length(|it| it.left, |it| it.right));
    let down = part(y, length(|it| it.top, |it| it.bottom));
    input::move_to(across, down);
}

/// The number that Windows gives a key, and whether it is one of the added ones, which tells the
/// arrows from the number block.
fn named(keysym: u32) -> Option<(u16, bool)> {
    Some(match keysym {
        0xff08 => (0x08, false),
        0xff09 | 0xfe20 => (0x09, false),
        0xff0d => (0x0d, false),
        0xff13 => (0x13, false),
        0xff14 => (0x91, false),
        0xff1b => (0x1b, false),
        0xff50 => (0x24, true),
        0xff51 => (0x25, true),
        0xff52 => (0x26, true),
        0xff53 => (0x27, true),
        0xff54 => (0x28, true),
        0xff55 => (0x21, true),
        0xff56 => (0x22, true),
        0xff57 => (0x23, true),
        0xff61 => (0x2c, true),
        0xff63 => (0x2d, true),
        0xff67 => (0x5d, true),
        0xffff => (0x2e, true),
        0xffe1 => (0x10, false),
        0xffe2 => (0xa1, false),
        0xffe3 => (CONTROL, false),
        0xffe4 => (CONTROL, true),
        0xffe5 => (0x14, false),
        0xffe9 | 0xffe7 => (ALT, false),
        // AltGr is the right Alt.
        0xffea | 0xffe8 | 0xfe03 => (ALT, true),
        0xffeb => (WINDOWS, true),
        0xffec => (0x5c, true),
        // F1 to F24.
        number @ 0xffbe..=0xffd5 => ((number - 0xffbe) as u16 + 0x70, false),
        _ => return None,
    })
}
