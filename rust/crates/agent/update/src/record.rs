//! What is known about the latest update, kept in the private folder beside the program.

use std::io::ErrorKind;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::{Layout, disk};

const MAX_RECORD_BYTES: u64 = 16 * 1024;
const MAX_MESSAGE_CHARS: usize = 400;

/// How an update ended, as the Hub hears it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Outcome {
    /// The Hub's mark for this attempt, empty when a person started it on the device.
    pub attempt: String,
    pub from: String,
    pub to: String,
    pub ok: bool,
    /// Why it failed. Empty when it did not.
    pub message: String,
    pub at_unix: i64,
}

/// A program beside the agent, on a device that has it. For the app of macOS these are the
/// checksums of the program inside it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Checksums {
    pub old_sha256: String,
    pub new_sha256: String,
}

/// An update from the moment the new program is ready until it ended. The earlier and the new
/// agent both read it, so a later version may only add fields that can be missing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Record {
    pub attempt: String,
    /// File name of the agent's program.
    pub program: String,
    pub from: String,
    pub to: String,
    pub old_sha256: String,
    pub new_sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub helper: Option<Checksums>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app: Option<Checksums>,
    /// How often the new program was started.
    pub starts: u32,
    /// Why the new program gave up, written by itself.
    pub problem: Option<String>,
    pub ended: Option<Outcome>,
}

impl Record {
    pub fn read(layout: &Layout) -> Option<Self> {
        let path = layout.record();
        let size = std::fs::symlink_metadata(&path).ok()?.len();
        if size > MAX_RECORD_BYTES {
            return None;
        }
        serde_json::from_slice(&std::fs::read(path).ok()?).ok()
    }

    pub fn write(&self, layout: &Layout) -> std::io::Result<()> {
        let bytes = serde_json::to_vec(self).map_err(std::io::Error::other)?;
        // A name of its own: `part` may be a download.
        let part = layout.folder().join("update.json.part");
        disk::write_whole(&layout.record(), &part, &bytes)
    }

    pub fn is_open(&self) -> bool {
        self.ended.is_none()
    }

    /// Ends the update. `problem` is why it failed.
    pub fn end(&mut self, problem: Option<String>) -> Outcome {
        let short = |text: String| text.chars().take(MAX_MESSAGE_CHARS).collect();
        let outcome = Outcome {
            attempt: self.attempt.clone(),
            from: self.from.clone(),
            to: self.to.clone(),
            ok: problem.is_none(),
            message: problem.map(short).unwrap_or_default(),
            at_unix: now_unix(),
        };
        self.ended = Some(outcome.clone());
        outcome
    }
}

/// Removes everything of an update but the record of how it ended.
pub fn clean(layout: &Layout) {
    // The earlier agent goes first: without it nothing goes back any more.
    let previous = Some(layout.previous()).filter(|path| !crate::start::is_from(path));
    let others = [
        layout.previous_helper(),
        layout.new_program(),
        layout.new_helper(),
        layout.previous_app(),
        layout.new_app(),
        layout.other_app(),
        layout.back(),
        layout.part(),
    ];
    for path in previous.into_iter().chain(others) {
        if let Err(err) = disk::remove_all(&path)
            && err.kind() != ErrorKind::NotADirectory
        {
            log::warn!("cannot remove {}: {err}", path.display());
        }
    }
    disk::remove_aside(layout.folder());
}

pub fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |time| time.as_secs().cast_signed())
}
