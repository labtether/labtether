//! Control-mode client managing one `tmux -u -C attach-session` piped child,
//! ported from Go's `internal/agentcore/remoteaccess/tmux_control_client.go`.

use std::collections::VecDeque;
use std::io::{PipeReader, Read, Write};
use std::os::fd::AsFd;
use std::process::{ChildStdin, ChildStdout};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{RecvTimeoutError, sync_channel};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use labtether_agent_platform::process::{Readiness, wait_readable};
use labtether_agent_security::{CommandPolicy, PipedKiller, RunError, RunRequest};

use super::tmux_protocol::{tmux_guard_is_own, tmux_guard_stamp};

/// Maximum control-mode line length (8 MiB).
const TMUX_MAX_LINE_BYTES: usize = 8 << 20;
/// Maximum retained bytes per reply block (16 MiB); trims oldest lines first.
const TMUX_MAX_REPLY_BYTES: usize = 16 << 20;
/// Maximum in-flight commands waiting for replies.
const TMUX_MAX_PENDING_REPLIES: usize = 16_384;
/// Buffer size for stdout reads (64 KiB).
const TMUX_READ_BUF_BYTES: usize = 64 << 10;

pub const ERR_TMUX_CLIENT_ENDED: &str = "tmux control client ended";
pub const ERR_TMUX_BACKLOG: &str = "tmux control client has too many commands waiting";

/// Reply to one command line sent to `tmux -C`: one line-block per command.
#[derive(Debug, Default)]
pub struct TmuxReply {
    pub blocks: Vec<Vec<Vec<u8>>>,
    pub failed: String,
    pub lost: bool,
}

impl TmuxReply {
    pub fn err(&self) -> Result<(), String> {
        if self.lost {
            return Err(ERR_TMUX_CLIENT_ENDED.to_owned());
        }
        if !self.failed.is_empty() {
            return Err(self.failed.clone());
        }
        Ok(())
    }

    /// Returns the first line of `block` as UTF-8, or empty string if absent.
    pub fn first(&self, block: usize) -> String {
        self.blocks
            .get(block)
            .and_then(|lines| lines.first())
            .map(|line| String::from_utf8_lossy(line).into_owned())
            .unwrap_or_default()
    }
}

type ReplyCallback = Box<dyn FnOnce(TmuxReply) + Send>;
pub type NotifyCallback = Box<dyn FnMut(&[u8]) + Send>;

struct PendingReply {
    want: usize,
    bytes: usize,
    reply: TmuxReply,
    then: Option<ReplyCallback>,
}

struct QueueState {
    waiting: VecDeque<PendingReply>,
    ended: bool,
}

/// Manages stdin writes, ordered `%begin`/`%end`/`%error` reply demultiplexing,
/// and notification dispatch for one `tmux -u -C` process.
pub struct TmuxControlClient {
    stdin: Mutex<Option<ChildStdin>>,
    killer: PipedKiller,
    queue: Mutex<QueueState>,
    done: Mutex<bool>,
    done_changed: Condvar,
}

impl TmuxControlClient {
    /// Starts the piped `tmux -u -C` process via `policy` and spawns the reader
    /// thread. `notify` and `ended` run on the reader thread and must not block
    /// waiting for a reply.
    pub fn start(
        policy: &CommandPolicy,
        request: &RunRequest,
        notify: NotifyCallback,
        ended: Box<dyn FnOnce() + Send>,
    ) -> Result<Arc<Self>, RunError> {
        let mut child = policy.start_piped(request)?;
        let stdin = child.take_stdin();
        let Some((stdout, cancel_rx)) = child.take_stdout() else {
            return Err(RunError::Start(std::io::Error::other(
                "tmux control stdout pipe missing",
            )));
        };
        let killer = child.killer();
        let client = Arc::new(Self {
            stdin: Mutex::new(stdin),
            killer,
            queue: Mutex::new(QueueState {
                waiting: VecDeque::new(),
                ended: false,
            }),
            done: Mutex::new(false),
            done_changed: Condvar::new(),
        });
        let reader_client = Arc::clone(&client);
        let _ = thread::Builder::new()
            .name("tmux-control-read".to_owned())
            .spawn(move || {
                reader_client.read_loop(stdout, cancel_rx, notify, ended);
                let _ = child.wait();
                let mut done = reader_client
                    .done
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                *done = true;
                reader_client.done_changed.notify_all();
            });
        Ok(client)
    }

    /// Writes one command line to tmux stdin and queues `then` to run on the
    /// reader thread as soon as all `commands` reply blocks arrive.
    pub fn send(
        &self,
        line: &str,
        commands: usize,
        then: Option<ReplyCallback>,
    ) -> Result<(), String> {
        let mut stdin_guard = self
            .stdin
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        {
            let mut q = self
                .queue
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if q.ended {
                return Err(ERR_TMUX_CLIENT_ENDED.to_owned());
            }
            if q.waiting.len() >= TMUX_MAX_PENDING_REPLIES {
                return Err(ERR_TMUX_BACKLOG.to_owned());
            }
            q.waiting.push_back(PendingReply {
                want: commands,
                bytes: 0,
                reply: TmuxReply::default(),
                then,
            });
        }
        let Some(stdin) = stdin_guard.as_mut() else {
            return Err(ERR_TMUX_CLIENT_ENDED.to_owned());
        };
        let mut wire = Vec::with_capacity(line.len() + 1);
        wire.extend_from_slice(line.as_bytes());
        wire.push(b'\n');
        stdin.write_all(&wire).map_err(|err| err.to_string())?;
        let _ = stdin.flush();
        Ok(())
    }

    /// Sends one command line and waits for its reply up to `timeout` (aborting
    /// early if `cancelled` becomes `true`).
    pub fn call(
        &self,
        line: &str,
        commands: usize,
        timeout: Duration,
        cancelled: &AtomicBool,
    ) -> Result<TmuxReply, String> {
        let (tx, rx) = sync_channel(1);
        self.send(
            line,
            commands,
            Some(Box::new(move |reply| {
                let _ = tx.send(reply);
            })),
        )?;
        let deadline = Instant::now() + timeout;
        loop {
            if cancelled.load(Ordering::Acquire) {
                return Err("cancelled".to_owned());
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err("tmux control command timed out".to_owned());
            }
            match rx.recv_timeout(remaining.min(Duration::from_millis(50))) {
                Ok(reply) => {
                    reply.err()?;
                    return Ok(reply);
                }
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(ERR_TMUX_CLIENT_ENDED.to_owned());
                }
            }
        }
    }

    /// Detaches by terminating the `tmux -C` client process (the tmux session
    /// stays running on the server).
    pub fn kill(&self) {
        if let Ok(mut guard) = self.stdin.lock() {
            guard.take();
        }
        self.killer.kill();
    }

    /// Returns `true` once the reader thread and `tmux -C` process have exited.
    pub fn is_done(&self) -> bool {
        *self
            .done
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Blocks until the client process has exited and been reaped.
    pub fn wait_done(&self) {
        let mut guard = self
            .done
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        while !*guard {
            guard = self
                .done_changed
                .wait(guard)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
        }
    }

    fn read_loop(
        &self,
        mut stdout: ChildStdout,
        cancel_rx: PipeReader,
        mut notify: NotifyCallback,
        ended: Box<dyn FnOnce() + Send>,
    ) {
        let mut reader = LineReader::new();
        let mut stamp: Option<Vec<u8>> = None;
        let mut own = false;
        let mut lines: Vec<Vec<u8>> = Vec::new();
        let mut block_bytes = 0usize;

        while let Some(line) = reader.next_line(&mut stdout, &cancel_rx) {
            if stamp.is_none() {
                if let Some(begin) = tmux_guard_stamp(&line, "%begin") {
                    stamp = Some(begin.to_vec());
                    own = tmux_guard_is_own(begin);
                    lines.clear();
                    block_bytes = 0;
                    continue;
                }
                notify(&line);
                continue;
            }
            let (end_stamp, failed) = if let Some(s) = tmux_guard_stamp(&line, "%end") {
                (Some(s), false)
            } else if let Some(s) = tmux_guard_stamp(&line, "%error") {
                (Some(s), true)
            } else {
                (None, false)
            };
            if end_stamp != stamp.as_deref() {
                if own {
                    block_bytes += line.len();
                    lines.push(line);
                    while block_bytes > TMUX_MAX_REPLY_BYTES && lines.len() > 1 {
                        let dropped = lines.remove(0);
                        block_bytes = block_bytes.saturating_sub(dropped.len());
                    }
                }
                continue;
            }
            stamp = None;
            if !own {
                continue;
            }
            let completed = self.finish_block(std::mem::take(&mut lines), failed);
            if let Some((reply, Some(then))) = completed {
                then(reply);
            }
        }

        drop(stdout);
        let lost_callbacks = {
            let mut q = self
                .queue
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            q.ended = true;
            std::mem::take(&mut q.waiting)
        };
        for mut pending in lost_callbacks {
            if let Some(then) = pending.then.take() {
                pending.reply.lost = true;
                then(pending.reply);
            }
        }
        ended();
        if let Ok(mut guard) = self.stdin.lock() {
            guard.take();
        }
    }

    fn finish_block(
        &self,
        lines: Vec<Vec<u8>>,
        failed: bool,
    ) -> Option<(TmuxReply, Option<ReplyCallback>)> {
        let mut q = self
            .queue
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let front = q.waiting.front_mut()?;
        if failed {
            let text = lines
                .iter()
                .map(|l| String::from_utf8_lossy(l))
                .collect::<Vec<_>>()
                .join(" ");
            front.reply.failed = if text.is_empty() {
                "tmux command failed".to_owned()
            } else {
                text
            };
        } else {
            front.reply.blocks.push(lines);
        }
        front.bytes = 0;
        if failed || front.reply.blocks.len() >= front.want {
            let mut done = q.waiting.pop_front()?;
            return Some((done.reply, done.then.take()));
        }
        None
    }
}

struct LineReader {
    buf: Vec<u8>,
    scratch: Vec<u8>,
}

impl LineReader {
    fn new() -> Self {
        Self {
            buf: Vec::with_capacity(TMUX_READ_BUF_BYTES),
            scratch: vec![0u8; TMUX_READ_BUF_BYTES],
        }
    }

    fn next_line(&mut self, stdout: &mut ChildStdout, cancel: &PipeReader) -> Option<Vec<u8>> {
        loop {
            if let Some(nl) = self.buf.iter().position(|&b| b == b'\n') {
                let mut line: Vec<u8> = self.buf.drain(..=nl).collect();
                line.pop();
                return Some(line);
            }
            if self.buf.len() > TMUX_MAX_LINE_BYTES {
                return None;
            }
            match wait_readable(stdout.as_fd(), cancel.as_fd()) {
                Ok(Readiness::Data) => {}
                Ok(Readiness::Cancelled) | Err(_) => return None,
            }
            match stdout.read(&mut self.scratch) {
                Ok(0) => return None,
                Ok(n) => self.buf.extend_from_slice(&self.scratch[..n]),
                Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => return None,
            }
        }
    }
}
