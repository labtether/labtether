//! Paced, bounded output queue between the tmux control-mode reader and the
//! Hub output streamer, ported from Go's
//! `internal/agentcore/remoteaccess/tmux_control_output.go`.

use std::io::{self, Read};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// Maximum terminal output bytes sent per WebSocket message in control mode.
pub const TMUX_OUTPUT_CHUNK_BYTES: usize = 64 << 10;
/// Token-bucket burst size (messages).
const TMUX_OUTPUT_BURST_MESSAGES: f64 = 32.0;
/// Token-bucket refill rate (messages per second).
const TMUX_OUTPUT_MESSAGES_PER_SEC: f64 = 32.0;
/// Maximum drain time after the shell exits so paced output finishes leaving.
pub const TMUX_OUTPUT_DRAIN_TIMEOUT: Duration = Duration::from_secs(10);
/// Maximum live shell output buffered before skipping ahead to a redraw (4 MiB).
const TMUX_LIVE_QUEUE_BYTES: usize = 4 << 20;
/// Threshold at which consumed front bytes are compacted out of the buffer (1 MiB).
const TMUX_QUEUE_COMPACT_BYTES: usize = 1 << 20;

type DrainHook = Arc<dyn Fn() + Send + Sync>;

struct QueueInner {
    buf: Vec<u8>,
    off: usize,
    screen: usize,
    ended: bool,
    closed: bool,
    tokens: f64,
    refilled: Instant,
    on_drained: Option<DrainHook>,
}

/// Shared output queue between the tmux reader and the Hub sender thread.
pub struct TmuxOutputQueue {
    inner: Mutex<QueueInner>,
    changed: Condvar,
}

impl TmuxOutputQueue {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            inner: Mutex::new(QueueInner {
                buf: Vec::new(),
                off: 0,
                screen: 0,
                ended: false,
                closed: false,
                tokens: TMUX_OUTPUT_BURST_MESSAGES,
                refilled: Instant::now(),
                on_drained: None,
            }),
            changed: Condvar::new(),
        })
    }

    /// Registers a callback invoked whenever the queue transitions to empty.
    pub fn set_on_drained(&self, hook: DrainHook) {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.on_drained = Some(hook);
    }

    /// Appends live shell output. Returns `false` without queueing if full.
    pub fn add_live(&self, data: &[u8]) -> bool {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if guard.closed {
            return false;
        }
        let live_start = guard.off.max(guard.screen);
        let live_len = guard.buf.len().saturating_sub(live_start);
        if live_len + data.len() > TMUX_LIVE_QUEUE_BYTES {
            return false;
        }
        guard.buf.extend_from_slice(data);
        self.changed.notify_all();
        true
    }

    /// Appends a bounded screen redraw (never counts against live shell space).
    pub fn add_screen(&self, data: &[u8]) {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if guard.closed {
            return;
        }
        guard.buf.extend_from_slice(data);
        guard.screen = guard.buf.len();
        self.changed.notify_all();
    }

    /// Drops queued live shell output while keeping any pending redrawn screen.
    pub fn discard(&self) {
        let notify_drain = {
            let mut guard = self
                .inner
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let keep = guard.off.max(guard.screen);
            if keep < guard.buf.len() {
                guard.buf.truncate(keep);
            }
            let empty = guard.off >= guard.buf.len();
            if empty {
                guard.buf.clear();
                guard.off = 0;
                guard.screen = 0;
            }
            if empty {
                guard.on_drained.clone()
            } else {
                None
            }
        };
        if let Some(hook) = notify_drain {
            hook();
        }
    }

    /// Returns the number of unread bytes currently queued.
    pub fn pending(&self) -> usize {
        let guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.buf.len().saturating_sub(guard.off)
    }

    /// Marks the stream finished so readers drain remaining bytes then hit EOF.
    pub fn end(&self) {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.ended = true;
        self.changed.notify_all();
    }

    /// Closes the queue immediately, dropping unread bytes and waking readers.
    pub fn close(&self) {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.closed = true;
        guard.buf.clear();
        guard.off = 0;
        guard.screen = 0;
        self.changed.notify_all();
    }

    /// Reads paced output bytes into `dst`, returning `0` on EOF/close.
    pub fn read_bytes(&self, dst: &mut [u8]) -> usize {
        loop {
            let mut guard = self
                .inner
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if guard.closed {
                return 0;
            }
            if guard.off < guard.buf.len() {
                let wait = take_token(&mut guard);
                if !wait.is_zero() {
                    let (next, _) = self
                        .changed
                        .wait_timeout(guard, wait)
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    drop(next);
                    continue;
                }
                let avail = guard.buf.len() - guard.off;
                let n = avail.min(dst.len());
                dst[..n].copy_from_slice(&guard.buf[guard.off..guard.off + n]);
                guard.off += n;
                let empty = guard.off == guard.buf.len();
                let drain_hook = if empty {
                    guard.off = 0;
                    guard.screen = 0;
                    if guard.buf.capacity() > TMUX_LIVE_QUEUE_BYTES / 4 {
                        guard.buf = Vec::new();
                    } else {
                        guard.buf.clear();
                    }
                    guard.on_drained.clone()
                } else {
                    if guard.off >= TMUX_QUEUE_COMPACT_BYTES {
                        let off = guard.off;
                        guard.screen = guard.screen.saturating_sub(off);
                        guard.buf.drain(..off);
                        guard.off = 0;
                    }
                    None
                };
                drop(guard);
                if let Some(hook) = drain_hook {
                    hook();
                }
                return n;
            }
            if guard.ended {
                return 0;
            }
            guard = self
                .changed
                .wait(guard)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            drop(guard);
        }
    }
}

fn take_token(state: &mut QueueInner) -> Duration {
    let now = Instant::now();
    let elapsed = now.saturating_duration_since(state.refilled).as_secs_f64();
    state.tokens =
        (state.tokens + elapsed * TMUX_OUTPUT_MESSAGES_PER_SEC).min(TMUX_OUTPUT_BURST_MESSAGES);
    state.refilled = now;
    if state.tokens >= 1.0 {
        state.tokens -= 1.0;
        return Duration::ZERO;
    }
    let secs = (1.0 - state.tokens) / TMUX_OUTPUT_MESSAGES_PER_SEC;
    Duration::from_secs_f64(secs.max(0.0))
}

/// `std::io::Read` adapter over an [`Arc<TmuxOutputQueue>`].
pub struct TmuxOutputReader(pub Arc<TmuxOutputQueue>);

impl Read for TmuxOutputReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        Ok(self.0.read_bytes(buf))
    }
}
