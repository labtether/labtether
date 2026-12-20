//! A long-running command with piped stdin and stdout (such as `tmux -u -C`
//! control mode), checked by [`CommandPolicy`].
//!
//! Includes a cancel pipe paired with the killer so a reader polling stdout
//! wakes immediately on kill even if a detached daemon (like the tmux server)
//! inherited the write end of stdout.

use std::io::{self, PipeReader, PipeWriter};
use std::process::{Child, ChildStdin, ChildStdout, ExitStatus, Stdio};
use std::sync::{Arc, Mutex, MutexGuard};

use labtether_agent_platform::process;

use crate::policy::CommandPolicy;
use crate::run::{RunError, RunRequest};

#[derive(Debug, Default)]
struct KillState {
    pid: Option<u32>,
    cancel_tx: Option<PipeWriter>,
}

/// Thread-safe handle to stop a [`PipedChild`] and wake its stdout reader.
#[derive(Debug, Clone)]
pub struct PipedKiller(Arc<Mutex<KillState>>);

impl PipedKiller {
    fn lock(&self) -> MutexGuard<'_, KillState> {
        self.0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Sends SIGKILL to the child process (not its daemon children) and closes
    /// the cancel pipe so any reader polling stdout exits immediately.
    pub fn kill(&self) {
        let mut guard = self.lock();
        guard.cancel_tx.take();
        if let Some(pid) = guard.pid {
            let _ = process::kill_process(i64::from(pid), "SIGKILL");
        }
    }
}

/// A started command with piped stdin/stdout and a cancelable reader handle.
#[derive(Debug)]
pub struct PipedChild {
    child: Child,
    stdin: Option<ChildStdin>,
    stdout: Option<ChildStdout>,
    cancel_rx: Option<PipeReader>,
    killer: PipedKiller,
}

impl CommandPolicy {
    /// Starts `request` with piped stdin/stdout and null stderr.
    pub fn start_piped(&self, request: &RunRequest) -> Result<PipedChild, RunError> {
        let mut command = self.command(request)?;
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let (cancel_rx, cancel_tx) = io::pipe().map_err(RunError::Start)?;
        let mut child = command.spawn().map_err(RunError::Start)?;
        let stdin = child.stdin.take();
        let stdout = child.stdout.take();
        let killer = PipedKiller(Arc::new(Mutex::new(KillState {
            pid: Some(child.id()),
            cancel_tx: Some(cancel_tx),
        })));
        Ok(PipedChild {
            child,
            stdin,
            stdout,
            cancel_rx: Some(cancel_rx),
            killer,
        })
    }
}

impl PipedChild {
    /// Takes the child's stdin pipe once.
    pub fn take_stdin(&mut self) -> Option<ChildStdin> {
        self.stdin.take()
    }

    /// Takes the child's stdout pipe and paired cancel reader once.
    pub fn take_stdout(&mut self) -> Option<(ChildStdout, PipeReader)> {
        Some((self.stdout.take()?, self.cancel_rx.take()?))
    }

    /// Returns a cloneable handle that kills the child and wakes the reader.
    pub fn killer(&self) -> PipedKiller {
        self.killer.clone()
    }

    /// Waits for the child to exit and reaps it safely (reserving the PID
    /// until `wait_ended` returns so [`PipedKiller::kill`] never targets a
    /// reused PID).
    pub fn wait(mut self) -> io::Result<ExitStatus> {
        self.reap()
    }

    fn reap(&mut self) -> io::Result<ExitStatus> {
        drop(self.stdin.take());
        let _ = process::wait_ended(self.child.id());
        {
            let mut guard = self.killer.lock();
            guard.pid = None;
            guard.cancel_tx.take();
        }
        self.child.wait()
    }
}

impl Drop for PipedChild {
    fn drop(&mut self) {
        if self.killer.lock().pid.is_some() {
            self.killer.kill();
            let _ = self.reap();
        }
    }
}
