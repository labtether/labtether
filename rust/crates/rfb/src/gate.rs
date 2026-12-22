//! What the Hub lets through from a viewer to a screen server.

use thiserror::Error;

use crate::password::CHALLENGE_BYTES;
use crate::reader::{Reader, be16, be32};
use crate::{
    MAX_CLIPBOARD_BYTES, Mode, VERSION_3_7, VERSION_3_8, VERSION_BYTES, from_viewer, security,
};

const MAX_ENCODINGS: usize = 64;

/// The viewer sent something that does not belong in a VNC connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error("The viewer sent something that is not VNC.")]
pub struct GateError;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Step {
    Version,
    SignIn,
    Answer,
    Share,
    Messages,
}

/// Reads everything a viewer sends and passes on whole messages that it knows. For a person who
/// may only watch, keys, clicks and text stop here, whatever their app does.
pub struct Gate {
    mode: Mode,
    step: Step,
    input: Reader,
}

impl Gate {
    pub fn new(mode: Mode) -> Self {
        Self {
            mode,
            step: Step::Version,
            input: Reader::default(),
        }
    }

    /// The viewer got past the sign-in of the screen server.
    pub fn signed_in(&self) -> bool {
        self.step == Step::Messages
    }

    /// Returns what may go to the screen server.
    pub fn pass(&mut self, bytes: &[u8]) -> Result<Vec<u8>, GateError> {
        self.input.push(bytes);
        let mut out = Vec::with_capacity(bytes.len());
        while self.advance(&mut out)? {}
        Ok(out)
    }

    fn advance(&mut self, out: &mut Vec<u8>) -> Result<bool, GateError> {
        let next = match self.step {
            Step::Version => {
                let Some(version) = self.input.take(VERSION_BYTES) else {
                    return Ok(false);
                };
                if version != VERSION_3_7 && version != VERSION_3_8 {
                    return Err(GateError);
                }
                out.extend_from_slice(version);
                Step::SignIn
            }
            Step::SignIn => {
                let Some(kind) = self.input.take(1).map(|bytes| bytes[0]) else {
                    return Ok(false);
                };
                out.push(kind);
                match kind {
                    security::NONE => Step::Share,
                    security::VNC_PASSWORD => Step::Answer,
                    _ => return Err(GateError),
                }
            }
            Step::Answer => {
                let Some(answer) = self.input.take(CHALLENGE_BYTES) else {
                    return Ok(false);
                };
                out.extend_from_slice(answer);
                Step::Share
            }
            Step::Share => {
                if self.input.take(1).is_none() {
                    return Ok(false);
                }
                // Always shared: a viewer must not end the connection of another person.
                out.push(1);
                Step::Messages
            }
            Step::Messages => return self.message(out),
        };
        self.step = next;
        Ok(true)
    }

    fn message(&mut self, out: &mut Vec<u8>) -> Result<bool, GateError> {
        let waiting = self.input.waiting();
        let Some(&kind) = waiting.first() else {
            return Ok(false);
        };
        let length = match kind {
            from_viewer::SET_PIXEL_FORMAT => 20,
            from_viewer::SET_ENCODINGS => {
                let Some(start) = self.input.peek(4) else {
                    return Ok(false);
                };
                let count = usize::from(be16(start, 2));
                if count > MAX_ENCODINGS {
                    return Err(GateError);
                }
                4 + 4 * count
            }
            from_viewer::UPDATE_REQUEST => 10,
            from_viewer::KEY => 8,
            from_viewer::POINTER => 6,
            from_viewer::CUT_TEXT => {
                let Some(start) = self.input.peek(8) else {
                    return Ok(false);
                };
                let count = be32(start, 4) as usize;
                if count > MAX_CLIPBOARD_BYTES {
                    return Err(GateError);
                }
                8 + count
            }
            _ => return Err(GateError),
        };
        let Some(message) = self.input.take(length) else {
            return Ok(false);
        };
        let is_input = matches!(
            kind,
            from_viewer::KEY | from_viewer::POINTER | from_viewer::CUT_TEXT
        );
        if self.mode == Mode::Control || !is_input {
            out.extend_from_slice(message);
        }
        Ok(true)
    }
}
