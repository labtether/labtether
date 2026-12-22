//! RFB, the protocol of VNC (RFC 6143), without any input or output of its own.
//!
//! - [`Client`] signs in to a screen server and keeps a copy of its screen.
//! - [`Keyboard`] turns key presses into the key codes that a screen server knows.
//! - [`Gate`] stands between a viewer and a screen server. The Hub uses it to pass on only
//!   what it knows, and no input from a person who may only watch.
//! - [`PictureOnly`] picks out what goes into a recording of the screen.
//!
//! None of them opens a connection: bytes go in and bytes come out.

mod client;
mod gate;
mod keyboard;
mod password;
mod picture_only;
mod reader;
mod screen;
mod zrle;

#[cfg(test)]
mod tests;

use thiserror::Error;

pub use client::{Client, Event, Mode, latin1};
pub use gate::{Gate, GateError};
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
