//! Bounded ordered input writer for a single session stream, ported from Go's
//! `internal/agentcore/streaminput/writer.go`.
//!
//! `enqueue` never blocks on stream I/O so a stalled backend cannot block the
//! Hub connection or keep close messages from arriving. Overflow explicitly
//! stops the session instead of dropping or reordering bytes.

use std::collections::VecDeque;
use std::io::Write;
use std::sync::{Arc, Condvar, Mutex};
use std::thread;

/// Maximum queued input messages per session.
pub const MAX_QUEUED_MESSAGES: usize = 64;
/// Maximum queued input bytes per session (1 MiB).
pub const MAX_QUEUED_BYTES: usize = 1024 * 1024;
/// Reason reported when a session's input backlog overflows.
pub const ERR_BACKLOG: &str = "its program did not read what was typed";
/// Keys that wait are put together up to this size, so typing alone does not
/// use up [`MAX_QUEUED_MESSAGES`].
const JOINED_BYTES: usize = 4096;

type FailureHook = Arc<dyn Fn(&str) + Send + Sync>;

struct QueueState {
    pending: VecDeque<Vec<u8>>,
    queued_bytes: usize,
    stopped: bool,
    failure: Option<String>,
}

struct WriterInner {
    state: Mutex<QueueState>,
    changed: Condvar,
    on_failure: Option<FailureHook>,
}

/// Serializes bounded input writes to one stream on a dedicated worker thread.
#[derive(Clone)]
pub struct StreamInputWriter {
    inner: Arc<WriterInner>,
}

impl StreamInputWriter {
    /// Starts a background writer owning `dst`. When a write fails or the
    /// backlog overflows, `on_failure` is invoked once before closing `dst`.
    pub fn new(mut dst: Box<dyn Write + Send>, on_failure: Option<FailureHook>) -> Self {
        let inner = Arc::new(WriterInner {
            state: Mutex::new(QueueState {
                pending: VecDeque::with_capacity(MAX_QUEUED_MESSAGES),
                queued_bytes: 0,
                stopped: false,
                failure: None,
            }),
            changed: Condvar::new(),
            on_failure,
        });
        let worker = Arc::clone(&inner);
        let _ = thread::Builder::new()
            .name("terminal-input".to_owned())
            .spawn(move || {
                loop {
                    let next = {
                        let mut guard = worker
                            .state
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner());
                        while guard.pending.is_empty() && !guard.stopped {
                            guard = worker
                                .changed
                                .wait(guard)
                                .unwrap_or_else(|poisoned| poisoned.into_inner());
                        }
                        if guard.stopped {
                            break;
                        }
                        guard.pending.pop_front()
                    };
                    let Some(chunk) = next else {
                        continue;
                    };
                    if let Err(err) = dst.write_all(&chunk) {
                        stop_inner(&worker, Some(err.to_string()));
                        break;
                    }
                    let _ = dst.flush();
                    let mut guard = worker
                        .state
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    guard.queued_bytes = guard.queued_bytes.saturating_sub(chunk.len());
                }
                drop(dst);
            });
        Self { inner }
    }

    /// Enqueues `data` without waiting for I/O. Overflow fails the session.
    pub fn enqueue(&self, data: Vec<u8>) -> Result<(), &'static str> {
        let mut guard = self
            .inner
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if guard.stopped {
            return Err("closed");
        }
        if data.is_empty() {
            return Ok(());
        }
        if let Some(last) = guard.pending.back_mut()
            && last.len() + data.len() <= JOINED_BYTES
        {
            last.extend_from_slice(&data);
            guard.queued_bytes += data.len();
            return Ok(());
        }
        if guard.pending.len() < MAX_QUEUED_MESSAGES
            && data.len() <= MAX_QUEUED_BYTES.saturating_sub(guard.queued_bytes)
        {
            guard.queued_bytes += data.len();
            guard.pending.push_back(data);
            self.inner.changed.notify_one();
            return Ok(());
        }
        drop(guard);
        stop_inner(&self.inner, Some(ERR_BACKLOG.to_owned()));
        Err(ERR_BACKLOG)
    }

    /// Stops the writer thread and drops queued bytes without recording an error.
    pub fn close(&self) {
        stop_inner(&self.inner, None);
    }

    /// Returns the recorded input failure reason, if any, or `fallback`.
    pub fn reason(&self, fallback: &str) -> String {
        let guard = self
            .inner
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.failure.clone().unwrap_or_else(|| fallback.to_owned())
    }
}

fn stop_inner(inner: &WriterInner, err: Option<String>) {
    let fire = {
        let mut guard = inner
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if guard.stopped {
            return;
        }
        guard.stopped = true;
        guard.pending.clear();
        guard.queued_bytes = 0;
        guard.failure = err.clone();
        inner.changed.notify_all();
        err
    };
    if let (Some(reason), Some(callback)) = (fire, &inner.on_failure) {
        callback(&reason);
    }
}
