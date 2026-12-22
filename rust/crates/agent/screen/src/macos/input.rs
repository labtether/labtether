//! Types and clicks. macOS takes a character as it is, whatever keyboard the device has. Only
//! shortcuts need the key that has the character.

use std::time::{Duration, Instant};

use labtether_agent_macos_sys::input::{self, Button, Held};
use labtether_agent_macos_sys::screen;
use labtether_rfb::KeyPress;

use crate::source::Hands;

/// Two clicks within this time and distance are a double click.
const DOUBLE_CLICK: Duration = Duration::from_millis(500);
const NEAR: u32 = 4;
/// Lines for one step of the wheel.
const LINES: i32 = 3;
const BUTTONS: [(u8, Button); 3] = [(0, Button::Left), (1, Button::Middle), (2, Button::Right)];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Key {
    Number(u16),
    Letter(char),
}

struct Click {
    button: Button,
    at: (u32, u32),
    time: Instant,
    count: i64,
}

#[derive(Default)]
pub struct Input {
    down: Vec<(u32, Key)>,
    buttons: u8,
    pointer: (u32, u32),
    last_click: Option<Click>,
}

impl Input {
    fn held(&self) -> Held {
        let has = |keysyms: [u32; 2]| self.down.iter().any(|(it, _)| keysyms.contains(it));
        Held {
            shift: has([0xffe1, 0xffe2]),
            control: has([0xffe3, 0xffe4]),
            option: has([0xffe9, 0xffea]),
            command: has([0xffeb, 0xffec]),
        }
    }

    fn find(&self, press: KeyPress) -> Option<Key> {
        let Some(letter) = press.letter() else {
            return named(press.keysym).map(Key::Number);
        };
        let held = self.held();
        // With one of these held, a character is a shortcut and not text.
        if held.control || held.command {
            let small = letter.to_lowercase().next().unwrap_or(letter);
            return input::key_for(small).map(Key::Number);
        }
        Some(Key::Letter(letter))
    }

    fn send(&self, key: Key, down: bool) {
        match key {
            Key::Number(number) => input::key(number, down, self.held()),
            Key::Letter(letter) => input::character(letter, down),
        }
    }

    /// How many clicks this one makes with those before it.
    fn count(&mut self, button: Button) -> i64 {
        let at = self.pointer;
        let is_near = |last: &Click| {
            last.button == button
                && last.time.elapsed() < DOUBLE_CLICK
                && last.at.0.abs_diff(at.0) <= NEAR
                && last.at.1.abs_diff(at.1) <= NEAR
        };
        let before = self.last_click.as_ref().filter(|last| is_near(last));
        let count = before.map_or(1, |last| last.count + 1);
        self.last_click = Some(Click {
            button,
            at,
            time: Instant::now(),
            count,
        });
        count
    }

    fn click(&mut self, button: Button, down: bool, (x, y): (f64, f64)) {
        let clicks = if down {
            self.count(button)
        } else {
            self.last_click.as_ref().map_or(1, |last| last.count)
        };
        input::button(button, down, x, y, clicks);
    }
}

impl Hands for Input {
    fn press(&mut self, press: KeyPress) {
        let before = self.down.iter().position(|(down, _)| *down == press.keysym);
        match (before, press.down) {
            // Held down, so it comes again.
            (Some(index), true) => self.send(self.down[index].1, true),
            (Some(index), false) => {
                let (_, key) = self.down.swap_remove(index);
                self.send(key, false);
            }
            (None, true) => {
                if let Some(key) = self.find(press) {
                    self.down.push((press.keysym, key));
                    self.send(key, true);
                }
            }
            (None, false) => {}
        }
    }

    fn point(&mut self, buttons: u8, x: u32, y: u32) {
        let place = on_desktop(x, y);
        if self.pointer != (x, y) {
            self.pointer = (x, y);
            let mut held = BUTTONS.iter();
            let held = held.find(|(bit, _)| self.buttons >> bit & 1 == 1);
            input::move_to(place.0, place.1, held.map(|(_, button)| *button));
        }
        let is_new = |bit: u8, before: u8| (buttons ^ before) >> bit & 1 == 1;
        let is_down = |bit: u8| buttons >> bit & 1 == 1;
        let before = std::mem::replace(&mut self.buttons, buttons);
        for (bit, button) in BUTTONS {
            if is_new(bit, before) {
                self.click(button, is_down(bit), place);
            }
        }
        for (bit, up, left) in [(3, 1, 0), (4, -1, 0), (5, 0, 1), (6, 0, -1)] {
            if is_new(bit, before) && is_down(bit) {
                input::wheel(up * LINES, left * LINES);
            }
        }
    }
}

impl Drop for Input {
    fn drop(&mut self) {
        while let Some((_, key)) = self.down.pop() {
            self.send(key, false);
        }
        let (x, y) = self.pointer;
        self.point(0, x, y);
    }
}

/// The picture starts at the display that is farthest to the left and to the top.
fn on_desktop(x: u32, y: u32) -> (f64, f64) {
    let displays = screen::displays().unwrap_or_default();
    let start = |side: fn(&screen::Display) -> f64| displays.iter().map(side).fold(0.0, f64::min);
    (
        f64::from(x) + start(|it| it.left),
        f64::from(y) + start(|it| it.top),
    )
}

/// The number that a Mac gives a key.
fn named(keysym: u32) -> Option<u16> {
    const FUNCTION_KEYS: [u16; 20] = [
        122, 120, 99, 118, 96, 97, 98, 100, 101, 109, 103, 111, 105, 107, 113, 106, 64, 79, 80, 90,
    ];
    Some(match keysym {
        0xff08 => 51,
        0xff09 | 0xfe20 => 48,
        0xff0d => 36,
        0xff1b => 53,
        0xff50 => 115,
        0xff51 => 123,
        0xff52 => 126,
        0xff53 => 124,
        0xff54 => 125,
        0xff55 => 116,
        0xff56 => 121,
        0xff57 => 119,
        // A Mac has Help in this place.
        0xff63 => 114,
        0xffff => 117,
        0xffe1 => 56,
        0xffe2 => 60,
        0xffe3 => 59,
        0xffe4 => 62,
        0xffe5 => 57,
        0xffe9 => 58,
        0xffea => 61,
        0xffeb => 55,
        0xffec => 54,
        number @ 0xffbe..=0xffd1 => FUNCTION_KEYS[(number - 0xffbe) as usize],
        _ => return None,
    })
}
