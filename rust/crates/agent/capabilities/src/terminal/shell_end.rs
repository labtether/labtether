//! Makes sure a closed terminal leaves no shell behind.
//!
//! The shell and the program in front of it are first told that their
//! terminal is gone, as when an SSH connection drops. One that ignores this
//! is stopped after [`GRACE`]. Programs a person moved out of the terminal on
//! purpose (`nohup`, `setsid`, a tmux server) are left alone.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use labtether_agent_platform::process::kill_group;

/// Time a shell gets to end by itself.
const GRACE: Duration = Duration::from_secs(2);

/// The shell of one terminal: the leader of its session and group.
#[derive(Clone, Default)]
pub struct Shell {
    pid: Option<u32>,
    ended: Arc<AtomicBool>,
}

impl Shell {
    pub fn new(pid: Option<u32>) -> Self {
        Self {
            pid,
            ended: Arc::default(),
        }
    }

    /// The shell was waited for, so its number may belong to another process.
    pub fn has_ended(&self) {
        self.ended.store(true, Ordering::Release);
    }

    pub fn is_running(&self) -> bool {
        !self.ended.load(Ordering::Acquire)
    }

    /// Stops the shell and the program `front` when they still run after
    /// [`GRACE`].
    pub fn stop_later(&self, front: Option<u32>) {
        let Some(pid) = self.pid else { return };
        let shell = self.clone();
        let _ = thread::Builder::new()
            .name("terminal-end".to_owned())
            .spawn(move || {
                thread::sleep(GRACE);
                if let Some(front) = front
                    && front != pid
                    && session_of(front) == Some(pid)
                {
                    let _ = kill_group(front);
                }
                if shell.is_running() {
                    let _ = kill_group(pid);
                }
            });
    }
}

/// The session a process belongs to, from `/proc/<pid>/stat`.
fn session_of(pid: u32) -> Option<u32> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // The name is in brackets and may hold spaces; state, parent, group and
    // session follow it.
    let (_, rest) = stat.rsplit_once(')')?;
    rest.split_whitespace().nth(3)?.parse().ok()
}
