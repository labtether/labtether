//! RFB, the protocol of VNC (RFC 6143), without any input or output of its own.
//!
//! - [`Client`] signs in to a screen server and keeps a copy of its screen.
//! - [`Host`] and [`Painter`] are a screen server, for an agent that shows the screen itself.
//!   They work on a [`Canvas`].
//! - [`Keyboard`] turns key presses into the key codes that a screen server knows.
//! - [`Gate`] stands between a viewer and a screen server. The Hub uses it to pass on only
//!   what it knows, and no input from a person who may only watch.
//! - [`PictureOnly`] picks out what goes into a recording of the screen.
//!
//! None of them opens a connection: bytes go in and bytes come out.

mod canvas;
mod client;
mod extension;
mod gate;
mod host;
mod keyboard;
mod password;
mod picture_only;
mod reader;
mod screen;
mod zrle;
mod zrle_write;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_host;

use thiserror::Error;

pub use canvas::{Canvas, Overlay};
pub use client::{Client, Event, Mode, TextProblem};
pub use extension::PointerKind;
pub use gate::{Gate, GateError};
pub use host::{GREETING, Host, Painter, Takes, Wish, copied_text};
pub use keyboard::{KeyPress, Keyboard, Modifiers, keysym};
pub use picture_only::PictureOnly;
pub use screen::{Rect, Screen, TILE, Tile};

/// Longest text that passes through the clipboard, in bytes.
pub const MAX_CLIPBOARD_BYTES: usize = 256 * 1024;

pub(crate) const VERSION_BYTES: usize = 12;
pub(crate) const VERSION_3_7: &[u8; VERSION_BYTES] = b"RFB 003.007\n";
pub(crate) const VERSION_3_8: &[u8; VERSION_BYTES] = b"RFB 003.008\n";

/// Ways to sign in to a screen server.
pub(crate) mod security {
    pub const NONE: u8 = 1;
    pub const VNC_PASSWORD: u8 = 2;
}

/// What a part of an update holds.
pub(crate) mod encoding {
    pub const RAW: i32 = 0;
    pub const COPY_RECT: i32 = 1;
    pub const ZRLE: i32 = 16;
    /// The screen has a new size.
    pub const DESKTOP_SIZE: i32 = -223;
    /// The shape of the pointer, sent apart from the picture.
    pub const CURSOR: i32 = -239;
    /// The size, and where each monitor lies on the screen.
    pub const SCREENS: i32 = -308;
}

/// First byte of what a viewer sends.
pub(crate) mod from_viewer {
    pub const SET_PIXEL_FORMAT: u8 = 0;
    pub const SET_ENCODINGS: u8 = 2;
    pub const UPDATE_REQUEST: u8 = 3;
    pub const KEY: u8 = 4;
    pub const POINTER: u8 = 5;
    pub const CUT_TEXT: u8 = 6;
}

/// Why the screen of a device cannot be shown.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum RfbError {
    #[error("The program on the device does not speak VNC.")]
    NotRfb,
    #[error("The VNC server on the device is too old. It needs RFB 3.7 or newer.")]
    TooOld,
    #[error("The VNC server asks for a password.")]
    PasswordNeeded,
    #[error("The VNC password is wrong.")]
    WrongPassword,
    #[error("The VNC server uses a sign-in that this app does not know.")]
    UnknownSignIn,
    /// In the words of the screen server.
    #[error("The VNC server refused the connection: {0}")]
    Refused(String),
    #[error("The screen of the device is too large to show.")]
    ScreenTooLarge,
    #[error("The VNC server sent something this app cannot read.")]
    BadData,
}

/// VNC sends text as Latin-1, where each byte is the character with that number.
pub(crate) fn from_latin1(bytes: &[u8]) -> String {
    bytes.iter().copied().map(char::from).collect()
}

/// Text in the form that VNC sends. `None` when a character does not exist there.
pub(crate) fn latin1(text: &str) -> Option<Vec<u8>> {
    let lines = text.replace("\r\n", "\n");
    lines
        .chars()
        .map(|letter| u8::try_from(u32::from(letter)).ok())
        .collect()
}
