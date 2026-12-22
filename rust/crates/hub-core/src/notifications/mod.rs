//! Telling a person about alerts: what is said, when it goes out, and in which words.
//!
//! - `progress` compares the alerts with what was already said through one channel. It joins a
//!   burst into one message, keeps devices that come and go quiet, and plans the next try.
//! - `text` turns that into sentences.
//! - `phone` decides which phone wants to hear about an alert.
//!
//! Nothing here sends anything. The Hub server does, and says how it went.

mod phone;
mod progress;
#[cfg(test)]
mod tests;
mod text;

use serde::{Deserialize, Serialize};

pub use phone::{PhonePreferences, PushCategory};
pub use progress::{Failure, Finished, MOST_IN_TEN_MINUTES, Message, Outcome, Progress};
pub use text::{Text, compose};

use crate::alerting::Severity;
use crate::device_alerts::AlertKind;

/// What an alert is about.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Topic {
    Offline,
    /// The device says that something is wrong. The summary is one word, such as "Degraded".
    Status,
    /// Anything else. The summary says it.
    #[default]
    Other,
}

impl Topic {
    pub fn of_summary(summary: &str) -> Self {
        if AlertKind::of_summary(summary) == AlertKind::Offline {
            Self::Offline
        } else if summary.trim().contains(' ') {
            Self::Other
        } else {
            Self::Status
        }
    }
}

/// The alert of one device as the channels see it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Alert {
    pub asset_id: String,
    pub name: String,
    pub summary: String,
    pub severity: Severity,
    /// When the alert opened. A later alert of the same device has another start.
    pub started_unix: i64,
    /// The time to name in the message. A device is offline since it was last heard, which is
    /// before the alert.
    pub since_unix: Option<i64>,
    /// `None` while it lasts.
    pub ended_unix: Option<i64>,
    pub acknowledged: bool,
    /// Silenced, or in maintenance.
    pub suppressed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Started,
    Ended,
    /// It started and ended before anybody could be told.
    Passed,
    /// It starts and ends again and again.
    Restless,
}

/// One thing to say about one device.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Item {
    pub asset_id: String,
    pub name: String,
    pub topic: Topic,
    pub summary: String,
    pub severity: Severity,
    pub phase: Phase,
    pub since_unix: Option<i64>,
    pub until_unix: Option<i64>,
    pub queued_unix: i64,
    /// An earlier state of the same alert was already said, so its end must be said too.
    #[serde(default)]
    pub follows: bool,
}
