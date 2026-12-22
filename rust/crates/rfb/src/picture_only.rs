//! What of a screen may go into a recording: the picture, and not the clipboard of the device.

use crate::RfbError;
use crate::client::MAX_TEXT_BYTES;
use crate::encoding;
use crate::extension::{ANY_TEXT, POINTER_KIND};
use crate::reader::{Reader, be16, be32};

/// Bytes of one pixel in the format that [`crate::Client`] asks for.
const PIXEL: usize = 4;

enum Step {
    Description,
    Message,
    /// So many parts of an update are still to come.
    Parts(u16),
    /// Bytes that belong to the picture, and the parts after them.
    Keep(usize, u16),
    Drop(usize),
}

/// Goes along with what a screen server sends from its description on, and keeps what
/// [`crate::Client::replay`] needs. It draws nothing.
pub struct PictureOnly {
    step: Step,
    input: Reader,
}

impl Default for PictureOnly {
    fn default() -> Self {
        Self {
            step: Step::Description,
            input: Reader::default(),
        }
    }
}

impl PictureOnly {
    /// Returns the bytes to record. `Err` when an app asked for a picture in a form that
    /// cannot be shown again.
    pub fn pass(&mut self, bytes: &[u8]) -> Result<Vec<u8>, RfbError> {
        self.input.push(bytes);
        let mut out = Vec::with_capacity(bytes.len());
        while self.advance(&mut out)? {}
        Ok(out)
    }

    fn advance(&mut self, out: &mut Vec<u8>) -> Result<bool, RfbError> {
        match self.step {
            Step::Description => {
                let Some(start) = self.input.peek(24) else {
                    return Ok(false);
                };
                let name = be32(start, 20) as usize;
                if name > MAX_TEXT_BYTES {
                    return Err(RfbError::BadData);
                }
                self.step = Step::Message;
                self.keep(24 + name, 0);
                Ok(true)
            }
            Step::Message => self.message(out),
            Step::Parts(0) => {
                self.step = Step::Message;
                Ok(true)
            }
            Step::Parts(left) => self.part(left - 1, out),
            Step::Keep(0, parts) => {
                self.step = Step::Parts(parts);
                Ok(true)
            }
            Step::Keep(left, parts) => {
                let count = left.min(self.input.waiting().len());
                out.extend_from_slice(self.input.take(count).unwrap_or_default());
                self.step = Step::Keep(left - count, parts);
                Ok(count > 0)
            }
            Step::Drop(0) => {
                self.step = Step::Message;
                Ok(true)
            }
            Step::Drop(left) => {
                let count = self.input.skip(left);
                self.step = Step::Drop(left - count);
                Ok(count > 0)
            }
        }
    }

    const fn keep(&mut self, count: usize, parts: u16) {
        self.step = Step::Keep(count, parts);
    }

    fn message(&mut self, out: &mut Vec<u8>) -> Result<bool, RfbError> {
        let Some(&kind) = self.input.waiting().first() else {
            return Ok(false);
        };
        let head = match kind {
            0 => 4,
            // Colours of a palette, which nothing here uses.
            1 => 6,
            // A sound.
            2 => 1,
            // Text that was copied on the device.
            3 => 8,
            _ => return Err(RfbError::BadData),
        };
        let Some(head) = self.input.take(head) else {
            return Ok(false);
        };
        self.step = match kind {
            0 => {
                out.extend_from_slice(head);
                Step::Parts(be16(head, 2))
            }
            1 => Step::Drop(usize::from(be16(head, 4)) * 6),
            3 => Step::Drop(be32(head, 4) as usize),
            _ => Step::Message,
        };
        Ok(true)
    }

    fn part(&mut self, left: u16, out: &mut Vec<u8>) -> Result<bool, RfbError> {
        const HEAD: usize = 12;
        let Some(head) = self.input.peek(HEAD) else {
            return Ok(false);
        };
        let (width, height) = (usize::from(be16(head, 4)), usize::from(be16(head, 6)));
        let pixels = width * height * PIXEL;
        let (head, more) = match be32(head, 8) as i32 {
            encoding::RAW => (HEAD, pixels),
            encoding::COPY_RECT => (HEAD, 4),
            encoding::DESKTOP_SIZE | ANY_TEXT | POINTER_KIND => (HEAD, 0),
            encoding::CURSOR => (HEAD, pixels + width.div_ceil(8) * height),
            encoding::SCREENS => {
                let Some(count) = self.input.peek(HEAD + 1).map(|start| start[HEAD]) else {
                    return Ok(false);
                };
                (HEAD, 4 + usize::from(count) * 16)
            }
            encoding::ZRLE => {
                let Some(start) = self.input.peek(HEAD + 4) else {
                    return Ok(false);
                };
                (HEAD + 4, be32(start, HEAD) as usize)
            }
            _ => return Err(RfbError::BadData),
        };
        let Some(head) = self.input.take(head) else {
            return Ok(false);
        };
        out.extend_from_slice(head);
        self.keep(more, left);
        Ok(true)
    }
}
