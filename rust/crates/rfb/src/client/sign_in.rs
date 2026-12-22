//! From the first word of the screen server to the size of its screen.

use super::{Client, Event, Step};
use crate::password::{self, CHALLENGE_BYTES};
use crate::reader::{be16, be32};
use crate::{RfbError, VERSION_3_7, VERSION_3_8, VERSION_BYTES, from_latin1, security};

/// The longest text a screen server says about itself.
/// The longest text a screen server says about itself.
pub(crate) const MAX_TEXT_BYTES: usize = 4 * 1024;
const MAX_REASON_CHARS: usize = 200;

impl Client {
    pub(super) fn version(&mut self, events: &mut Vec<Event>) -> Result<bool, RfbError> {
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
        events.push(Event::Greeted);
        self.step = Step::SignIns;
        Ok(true)
    }

    pub(super) fn sign_ins(&mut self) -> Result<bool, RfbError> {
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

    pub(super) fn refusal(&mut self) -> Result<bool, RfbError> {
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

    pub(super) fn challenge(&mut self) -> Result<bool, RfbError> {
        let Some(challenge) = self.input.take(CHALLENGE_BYTES) else {
            return Ok(false);
        };
        let password = self.password.as_deref().unwrap_or_default();
        self.output
            .extend_from_slice(&password::answer(password, challenge));
        self.step = Step::SignInResult;
        Ok(true)
    }

    pub(super) fn sign_in_result(&mut self) -> Result<bool, RfbError> {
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

    pub(super) fn signed_in(&mut self) {
        self.password = None;
        // Leave other viewers of the same screen connected.
        self.output.push(1);
        self.step = Step::Description;
    }

    pub(super) fn description(&mut self, events: &mut Vec<Event>) -> Result<bool, RfbError> {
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
}
