//! Holds new lines of the system log until the Hub has taken them. A line never waits for the
//! connection: when too many wait, the oldest go, and the Hub is told how many.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use labtether_protocol::{DeviceLogBatch, DeviceLogLine, LOG_BURST, LogPace, MAX_LOG_BATCH_LINES};
use tokio::sync::Notify;
use tokio::time::{Instant, sleep_until};

/// Lines kept while the connection is down or too many come.
const MAX_WAITING_LINES: usize = 200;
/// Lines often come together, so the first waits for the others.
const GATHER: Duration = Duration::from_secs(1);
/// The wait when more come than may go.
const SLOW_DOWN: Duration = Duration::from_secs(10);

/// Reads the system log of this device.
pub trait V3LogReader: Send + Sync + 'static {
    /// Starts to read with the first call. The reading ends when this is dropped.
    fn follow(&self) -> Arc<LogQueue>;
}

/// The lines that wait for the Hub.
pub struct LogQueue {
    waiting: Mutex<Waiting>,
    arrived: Notify,
}

struct Waiting {
    lines: VecDeque<DeviceLogLine>,
    dropped: u64,
    pace: LogPace,
    /// When the next batch goes.
    due: Instant,
}

impl Default for LogQueue {
    fn default() -> Self {
        let now = Instant::now();
        Self {
            waiting: Mutex::new(Waiting {
                lines: VecDeque::new(),
                dropped: 0,
                pace: LogPace::new(LOG_BURST, now.into_std()),
                due: now,
            }),
            arrived: Notify::new(),
        }
    }
}

impl LogQueue {
    /// Adds a line without waiting.
    pub fn push(&self, line: DeviceLogLine) {
        let mut waiting = self.lock();
        if waiting.lines.is_empty() {
            waiting.due = waiting.due.max(Instant::now() + GATHER);
        }
        if waiting.lines.len() >= MAX_WAITING_LINES {
            waiting.lines.pop_front();
            waiting.dropped += 1;
        }
        waiting.lines.push_back(line);
        drop(waiting);
        self.arrived.notify_one();
    }

    /// Takes back what could not be sent. Its oldest lines go when that is too much.
    pub(super) fn put_back(&self, batch: DeviceLogBatch) {
        let mut waiting = self.lock();
        waiting.dropped += batch.dropped;
        for line in batch.lines.into_iter().rev() {
            if waiting.lines.len() < MAX_WAITING_LINES {
                waiting.lines.push_front(line);
            } else {
                waiting.dropped += 1;
            }
        }
    }

    /// Waits for the next lines. Nothing is lost when the wait is given up.
    async fn next(&self) -> DeviceLogBatch {
        loop {
            let due = {
                let waiting = self.lock();
                (!waiting.lines.is_empty()).then_some(waiting.due)
            };
            match due {
                None => self.arrived.notified().await,
                Some(due) => {
                    sleep_until(due).await;
                    if let Some(batch) = self.lock().take(Instant::now()) {
                        return batch;
                    }
                }
            }
        }
    }

    fn lock(&self) -> MutexGuard<'_, Waiting> {
        self.waiting.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Waiting {
    fn take(&mut self, now: Instant) -> Option<DeviceLogBatch> {
        let wanted = self.lines.len().min(MAX_LOG_BATCH_LINES);
        let granted = self.pace.take(wanted, now.into_std());
        self.due = now + if granted < wanted { SLOW_DOWN } else { GATHER };
        (granted > 0).then(|| DeviceLogBatch {
            sent_unix: unix_now(),
            lines: self.lines.drain(..granted).collect(),
            dropped: std::mem::take(&mut self.dropped),
        })
    }
}

/// The next lines of `queue`; without one it waits for ever.
pub(super) async fn next_batch(queue: Option<&LogQueue>) -> DeviceLogBatch {
    match queue {
        Some(queue) => queue.next().await,
        None => std::future::pending().await,
    }
}

fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|now| i64::try_from(now.as_secs()).ok())
        .unwrap_or(0)
}
