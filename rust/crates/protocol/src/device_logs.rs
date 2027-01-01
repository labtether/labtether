//! Log lines that a device sends to the Hub by itself, and how many of them.

use std::time::Instant;

use serde::{Deserialize, Serialize};

/// A Hub says this word when a device joins, if it takes [`DeviceLogBatch`]. An older Hub says
/// nothing, and gets no lines.
pub const LOGS_FEATURE: &str = "logs";
/// Most lines in one batch. Their control characters are gone, so a full one always fits in a
/// frame.
pub const MAX_LOG_BATCH_LINES: usize = 50;
/// Longest message of a line. The rest is cut off.
pub const MAX_LOG_MESSAGE_BYTES: usize = 2048;
/// Longest name of the program that wrote a line.
pub const MAX_LOG_SOURCE_BYTES: usize = 128;
/// Lines a device may send at once after a quiet time.
pub const LOG_BURST: u32 = 300;
/// Lines a device may send in the long run.
pub const LOG_LINES_PER_SECOND: f64 = 1.0;

/// One line of a device's system log.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceLogLine {
    /// When it was written, on the clock of the device.
    #[serde(default)]
    pub at_unix: i64,
    #[serde(default)]
    pub level: String,
    /// The program that wrote it.
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub message: String,
}

/// New lines, oldest first. The Hub knows the device from the connection.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceLogBatch {
    /// The clock of the device when it sent this.
    #[serde(default)]
    pub sent_unix: i64,
    #[serde(default)]
    pub lines: Vec<DeviceLogLine>,
    /// Lines left out since the last batch.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub dropped: u64,
}

fn is_zero(count: &u64) -> bool {
    *count == 0
}

/// How many lines may go now: [`LOG_LINES_PER_SECOND`], saved up to a burst.
#[derive(Debug, Clone)]
pub struct LogPace {
    burst: f64,
    left: f64,
    at: Instant,
}

impl LogPace {
    pub fn new(burst: u32, now: Instant) -> Self {
        let burst = f64::from(burst);
        Self {
            burst,
            left: burst,
            at: now,
        }
    }

    /// Returns how many of `wanted` lines may go, and counts them.
    pub fn take(&mut self, wanted: usize, now: Instant) -> usize {
        self.refill(now);
        let granted = wanted.min(self.left as usize);
        self.left -= granted as f64;
        granted
    }

    /// Nothing was sent for so long that a new pace would be the same.
    pub fn is_rested(&mut self, now: Instant) -> bool {
        self.refill(now);
        self.left >= self.burst
    }

    fn refill(&mut self, now: Instant) {
        let quiet = now.saturating_duration_since(self.at).as_secs_f64();
        self.left = (self.left + quiet * LOG_LINES_PER_SECOND).min(self.burst);
        self.at = now;
    }
}
