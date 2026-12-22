//! Notices when somebody copies text.

use std::time::{Duration, Instant};

use x11rb::connection::Connection;
use x11rb::protocol::Event;
use x11rb::protocol::xfixes::{ConnectionExt as _, SelectionEventMask};
use x11rb::protocol::xproto::{
    Atom, AtomEnum, ConnectionExt as _, CreateWindowAux, PropMode, Window, WindowClass,
};
use x11rb::rust_connection::RustConnection;

use super::{Failure, next_event};

/// Password managers mark what they copy with it.
const HINT: &[u8] = b"x-kde-passwordManagerHint";
const SECRET: &[u8] = b"secret";
const HINT_TIME: Duration = Duration::from_millis(300);

pub struct Changes {
    conn: RustConnection,
    window: Window,
    clipboard: Atom,
    hint: Atom,
}

impl Changes {
    pub fn new() -> Result<Self, Failure> {
        let (conn, screen) = x11rb::connect(None)?;
        let root = conn.setup().roots[screen].root;
        conn.xfixes_query_version(5, 0)?.reply()?;
        let clipboard = conn.intern_atom(false, b"CLIPBOARD")?.reply()?.atom;
        let hint = conn.intern_atom(false, HINT)?.reply()?.atom;
        let window = conn.generate_id()?;
        conn.create_window(
            x11rb::COPY_DEPTH_FROM_PARENT,
            window,
            root,
            0,
            0,
            1,
            1,
            0,
            WindowClass::INPUT_ONLY,
            x11rb::COPY_FROM_PARENT,
            &CreateWindowAux::new(),
        )?
        .check()?;
        conn.xfixes_select_selection_input(
            root,
            clipboard,
            SelectionEventMask::SET_SELECTION_OWNER,
        )?
        .check()?;
        Ok(Self {
            conn,
            window,
            clipboard,
            hint,
        })
    }

    /// Whether there is new text that may leave this device.
    pub fn wait(&mut self, most: Duration) -> bool {
        match next_event(&self.conn, Instant::now() + most) {
            Ok(Some(Event::XfixesSelectionNotify(_))) => {
                !self.is_secret().inspect_err(warn).unwrap_or(true)
            }
            Ok(_) => false,
            Err(error) => {
                warn(&error);
                std::thread::sleep(most);
                false
            }
        }
    }

    fn is_secret(&self) -> Result<bool, Failure> {
        let (window, hint) = (self.window, self.hint);
        self.conn
            .change_property(PropMode::REPLACE, window, hint, AtomEnum::STRING, 8, 0, &[])?;
        self.conn
            .convert_selection(window, self.clipboard, hint, hint, x11rb::CURRENT_TIME)?;
        let until = Instant::now() + HINT_TIME;
        while let Some(event) = next_event(&self.conn, until)? {
            if let Event::SelectionNotify(answer) = event {
                if answer.property == x11rb::NONE {
                    return Ok(false);
                }
                let value = self
                    .conn
                    .get_property(true, window, hint, AtomEnum::ANY, 0, 16)?
                    .reply()?;
                return Ok(value.value.starts_with(SECRET));
            }
        }
        Ok(false)
    }
}

fn warn(error: &Failure) {
    log::warn!("cannot look at the clipboard: {error}");
}
