//! Types and clicks with the test keyboard and mouse of the X server.

use std::collections::VecDeque;

use labtether_rfb::KeyPress;
use x11rb::NONE;
use x11rb::connection::Connection;
use x11rb::protocol::xkb::{ConnectionExt as _, ID};
use x11rb::protocol::xproto::{
    BUTTON_PRESS_EVENT, BUTTON_RELEASE_EVENT, ConnectionExt as _, KEY_PRESS_EVENT,
    KEY_RELEASE_EVENT, KeyButMask, MOTION_NOTIFY_EVENT, Window,
};
use x11rb::protocol::xtest::ConnectionExt as _;
use x11rb::rust_connection::RustConnection;

use super::Failure;
use super::keys::{Layout, Place};
use crate::source::Hands;

const SHIFT: u32 = 0xffe1;
const LEVEL3: u32 = 0xfe03;
const MODIFIERS: std::ops::RangeInclusive<u32> = 0xffe1..=0xffee;
const BUTTONS: u8 = 7;
/// So many keys may stand in for characters that the keyboard does not have. A program that is
/// slow to notice the change still gets the right one, because each key is used in turn.
const MOST_SPARE: usize = 8;

pub struct Input {
    conn: RustConnection,
    root: Window,
    /// Which key went down for what the viewer pressed. The layout may change in between.
    down: Vec<(u32, u8)>,
    buttons: u8,
    /// Keys that stand in for a character. They get nothing on them again at the end.
    lent: VecDeque<(u32, u8)>,
}

/// The keys that are down now.
struct Held {
    shift: bool,
    caps_lock: bool,
    /// Ctrl, Alt or the Windows key: the person means a shortcut.
    shortcut: bool,
    level3: bool,
}

impl Input {
    pub fn open() -> Result<Self, Failure> {
        let (conn, screen) = x11rb::connect(None)?;
        conn.xtest_get_version(2, 2)?.reply()?;
        conn.xkb_use_extension(1, 0)?.reply()?;
        let root = conn.setup().roots[screen].root;
        Ok(Self {
            conn,
            root,
            down: Vec::new(),
            buttons: 0,
            lent: VecDeque::new(),
        })
    }

    /// Asks each time, because the person at the device may choose another layout at any time.
    fn layout(&self) -> Result<Layout, Failure> {
        let setup = self.conn.setup();
        let (first, last) = (setup.min_keycode, setup.max_keycode);
        let map = self.conn.get_keyboard_mapping(first, last - first + 1)?;
        let state = self.conn.xkb_get_state(ID::USE_CORE_KBD.into())?;
        let map = map.reply()?;
        let group = state.reply()?.group;
        Ok(Layout::new(
            first,
            map.keysyms_per_keycode,
            map.keysyms,
            group.into(),
        ))
    }

    fn held(&self) -> Result<Held, Failure> {
        let mask = self.conn.query_pointer(self.root)?.reply()?.mask;
        let has = |key: KeyButMask| mask.contains(key);
        Ok(Held {
            shift: has(KeyButMask::SHIFT),
            caps_lock: has(KeyButMask::LOCK),
            shortcut: has(KeyButMask::CONTROL) || has(KeyButMask::MOD1) || has(KeyButMask::MOD4),
            level3: has(KeyButMask::MOD5),
        })
    }

    fn key(&self, keycode: u8, down: bool) -> Result<(), Failure> {
        let kind = if down {
            KEY_PRESS_EVENT
        } else {
            KEY_RELEASE_EVENT
        };
        self.conn
            .xtest_fake_input(kind, keycode, 0, NONE, 0, 0, 0)?;
        Ok(())
    }

    fn try_press(&mut self, KeyPress { keysym, down }: KeyPress) -> Result<(), Failure> {
        let before = self.down.iter().position(|(pressed, _)| *pressed == keysym);
        match (before, down) {
            // The X server repeats a key that stays down.
            (Some(_), true) => return Ok(()),
            (Some(index), false) => {
                let (_, keycode) = self.down.swap_remove(index);
                self.key(keycode, false)?;
            }
            (None, false) => return Ok(()),
            (None, true) => {
                let layout = self.layout()?;
                if let Some(place) = layout.find(keysym) {
                    self.press_at(&layout, place, keysym)?;
                } else if let Some(keycode) = self.lend(&layout, keysym)? {
                    self.key(keycode, true)?;
                    self.down.push((keysym, keycode));
                }
            }
        }
        self.conn.flush()?;
        Ok(())
    }

    /// Presses the key, and for that moment holds or lets go Shift and AltGr as it needs them.
    fn press_at(&mut self, layout: &Layout, place: Place, keysym: u32) -> Result<(), Failure> {
        let held = self.held()?;
        let is_plain = MODIFIERS.contains(&keysym) || (held.shortcut && !place.level3);
        let shift = place.shift != (place.is_letter && held.caps_lock);
        let mut around = Vec::new();
        if !is_plain {
            let mut need = |wanted: bool, is_held: bool, keysym: u32| {
                let keys = self.down.iter().filter(|(pressed, _)| *pressed == keysym);
                let held = keys.map(|(_, keycode)| *keycode).next();
                let key = held.or_else(|| layout.find(keysym).map(|place| place.keycode));
                if let Some(key) = key.filter(|_| wanted != is_held) {
                    around.push((key, wanted));
                }
            };
            need(shift, held.shift, SHIFT);
            need(place.level3, held.level3, LEVEL3);
        }
        for (key, down) in &around {
            self.key(*key, *down)?;
        }
        self.key(place.keycode, true)?;
        for (key, down) in around.iter().rev() {
            self.key(*key, !*down)?;
        }
        self.down.push((keysym, place.keycode));
        Ok(())
    }

    /// Puts a character on a key that has none.
    fn lend(&mut self, layout: &Layout, keysym: u32) -> Result<Option<u8>, Failure> {
        let free = if self.lent.len() < MOST_SPARE {
            layout.spare().next()
        } else {
            None
        };
        let Some(keycode) = free.or_else(|| self.lent.pop_front().map(|(_, keycode)| keycode))
        else {
            log::warn!("the keyboard of this device has no key left for a character");
            return Ok(None);
        };
        self.conn
            .change_keyboard_mapping(1, keycode, 2, &[keysym, keysym])?
            .check()?;
        self.lent.push_back((keysym, keycode));
        Ok(Some(keycode))
    }

    fn try_point(&mut self, buttons: u8, x: u32, y: u32) -> Result<(), Failure> {
        let place = |at: u32| i16::try_from(at).unwrap_or(i16::MAX);
        self.conn
            .xtest_fake_input(MOTION_NOTIFY_EVENT, 0, 0, self.root, place(x), place(y), 0)?;
        for index in 0..BUTTONS {
            let (now, before) = (buttons >> index & 1, self.buttons >> index & 1);
            let kind = match (now, before) {
                (1, 0) => BUTTON_PRESS_EVENT,
                (0, 1) => BUTTON_RELEASE_EVENT,
                _ => continue,
            };
            self.conn
                .xtest_fake_input(kind, index + 1, 0, NONE, 0, 0, 0)?;
        }
        self.buttons = buttons;
        self.conn.flush()?;
        Ok(())
    }

    fn let_go(&mut self) -> Result<(), Failure> {
        for (_, keycode) in std::mem::take(&mut self.down) {
            self.key(keycode, false)?;
        }
        let place = self.conn.query_pointer(self.root)?.reply()?;
        let (x, y) = (place.root_x.max(0) as u32, place.root_y.max(0) as u32);
        self.try_point(0, x, y)?;
        for (_, keycode) in std::mem::take(&mut self.lent) {
            self.conn.change_keyboard_mapping(1, keycode, 1, &[0])?;
        }
        // Waits until the server has done it all.
        self.conn.get_input_focus()?.reply()?;
        Ok(())
    }
}

impl Hands for Input {
    fn press(&mut self, key: KeyPress) {
        if let Err(error) = self.try_press(key) {
            log::warn!("a key did not reach the screen: {error}");
        }
    }

    fn point(&mut self, buttons: u8, x: u32, y: u32) {
        if let Err(error) = self.try_point(buttons, x, y) {
            log::warn!("the mouse did not reach the screen: {error}");
        }
    }
}

impl Drop for Input {
    fn drop(&mut self) {
        // It fails when the session of the person is over, and with it the keyboard.
        let _ = self.let_go();
    }
}
