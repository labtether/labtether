//! Log lines that agents send by themselves. The device is the one that signed in, whatever a
//! batch says, and each device has its own limit.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use labtether_hub_db::unix_now;
use labtether_protocol::{
    DeviceLogBatch, DeviceLogLine, LOG_BURST, LogPace, MAX_LOG_BATCH_LINES, MAX_LOG_MESSAGE_BYTES,
    MAX_LOG_SOURCE_BYTES,
};

use crate::routes_admin::{AdminApiState, LogEntry, is_level, norm_level};

/// An agent keeps the same pace by itself, also after a restart.
const BURST: u32 = 2 * LOG_BURST;
/// How often the log says that lines were left out.
const SAY_EVERY: Duration = Duration::from_secs(60);
/// A device whose clock differs by more gets the time of the Hub.
const CLOCK_TOLERANCE_SECS: i64 = 60;
const OWN_SOURCE: &str = "labtether";

/// Takes log lines from the connections of agents.
#[derive(Clone)]
pub(crate) struct DeviceLogs {
    store: AdminApiState,
    senders: Arc<Mutex<HashMap<String, Sender>>>,
}

/// What is known about a device that sent lines a short time ago.
struct Sender {
    pace: LogPace,
    dropped: u64,
    said_at: Option<Instant>,
}

impl DeviceLogs {
    pub(crate) fn new(store: AdminApiState) -> Self {
        Self {
            store,
            senders: Arc::default(),
        }
    }

    /// Keeps the lines of the device `asset_id`, up to its limit, and counts the others.
    pub(crate) async fn take(&self, asset_id: &str, batch: DeviceLogBatch) {
        let (now, clock) = (Instant::now(), unix_now());
        let ahead = match batch.sent_unix {
            0 => 0,
            sent => sent.saturating_sub(clock),
        };
        let ahead = if ahead.saturating_abs() > CLOCK_TOLERANCE_SECS {
            ahead
        } else {
            0
        };
        let sent = batch.lines.len();
        let mut lines: Vec<LogEntry> = batch
            .lines
            .into_iter()
            .take(MAX_LOG_BATCH_LINES)
            .filter_map(|line| entry(asset_id, line, ahead, clock))
            .collect();
        {
            let mut senders = self.senders();
            let sender = senders.entry(asset_id.to_owned()).or_insert(Sender {
                pace: LogPace::new(BURST, now),
                dropped: 0,
                said_at: None,
            });
            let granted = sender.pace.take(lines.len(), now);
            let over = sent.saturating_sub(MAX_LOG_BATCH_LINES) + lines.len() - granted;
            lines.truncate(granted);
            sender.dropped = sender
                .dropped
                .saturating_add(batch.dropped)
                .saturating_add(over as u64);
            lines.extend(sender.say_dropped(asset_id, now, clock));
        }
        self.keep(asset_id, lines).await;
    }

    /// Says what is still to be said about lines that were left out. Called from time to time.
    pub(crate) async fn settle(&self, asset_id: &str) {
        let now = Instant::now();
        let line = {
            let mut senders = self.senders();
            let Some(sender) = senders.get_mut(asset_id) else {
                return;
            };
            let line = sender.say_dropped(asset_id, now, unix_now());
            if line.is_none() && sender.dropped == 0 && sender.pace.is_rested(now) {
                senders.remove(asset_id);
            }
            line
        };
        self.keep(asset_id, line.into_iter().collect()).await;
    }

    async fn keep(&self, asset_id: &str, lines: Vec<LogEntry>) {
        if lines.is_empty() {
            return;
        }
        if let Err(err) = self.store.keep_logs(lines).await {
            eprintln!("labtether-hub: log lines of {asset_id} not saved: {err}");
        }
    }

    fn senders(&self) -> MutexGuard<'_, HashMap<String, Sender>> {
        self.senders.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Sender {
    fn say_dropped(&mut self, asset_id: &str, now: Instant, clock: i64) -> Option<LogEntry> {
        let waits = |at: Instant| now.saturating_duration_since(at) < SAY_EVERY;
        if self.dropped == 0 || self.said_at.is_some_and(waits) {
            return None;
        }
        self.said_at = Some(now);
        let message = match std::mem::take(&mut self.dropped) {
            1 => "1 line was left out: too many at once".to_owned(),
            count => format!("{count} lines were left out: too many at once"),
        };
        Some(LogEntry {
            asset_id: asset_id.to_owned(),
            level: "warn".to_owned(),
            source: OWN_SOURCE.to_owned(),
            message,
            timestamp_unix: clock,
            ..LogEntry::default()
        })
    }
}

/// One line as it is stored, or `None` without a text. `ahead` is how far the clock of the device
/// is off.
fn entry(asset_id: &str, line: DeviceLogLine, ahead: i64, clock: i64) -> Option<LogEntry> {
    let message = tidy(&line.message, MAX_LOG_MESSAGE_BYTES);
    if message.is_empty() {
        return None;
    }
    let source = tidy(&line.source, MAX_LOG_SOURCE_BYTES);
    let level = norm_level(&line.level);
    let at = line.at_unix.saturating_sub(ahead);
    Some(LogEntry {
        id: String::new(),
        asset_id: asset_id.to_owned(),
        level: if is_level(&level) {
            level
        } else {
            "info".to_owned()
        },
        source: if source.is_empty() {
            "agent".to_owned()
        } else {
            source
        },
        message,
        timestamp_unix: if line.at_unix > 0 && at > 0 {
            at.min(clock)
        } else {
            clock
        },
    })
}

/// Without control characters, which PostgreSQL may refuse, and not longer than `most` bytes.
fn tidy(text: &str, most: usize) -> String {
    let text = text.trim();
    let text = &text[..text.floor_char_boundary(most)];
    text.replace(|c: char| c.is_control() && c != '\n' && c != '\t', "?")
}
