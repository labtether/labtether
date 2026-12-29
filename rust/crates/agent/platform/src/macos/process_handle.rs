//! One running macOS process, checked by `(pid, start_sec, start_usec)`
//! before signaling and waited for via `kqueue(EVFILT_PROC, NOTE_EXIT)`.

use std::io;
use std::time::Duration;

use labtether_agent_macos_sys as sys;
use rustix::io::Errno;
use rustix::process::{Pid, Signal, kill_process};

pub struct ProcessHandle {
    id: sys::ProcessIdentity,
}

impl ProcessHandle {
    /// Fails with `NotFound` when no process has this ID.
    pub fn open(pid: i64) -> io::Result<Self> {
        let pid = i32::try_from(pid)
            .ok()
            .filter(|&p| p > 0)
            .ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
        let (id, _) = sys::process_identity(pid)?;
        Ok(Self { id })
    }

    /// Asks the process to end, or with `force` ends it, after re-verifying
    /// its start-time identity so a reused PID is never signaled.
    pub fn signal(&self, force: bool) -> io::Result<()> {
        let (current, _) = sys::process_identity(self.id.pid)?;
        if current != self.id {
            return Err(io::Error::from(io::ErrorKind::NotFound));
        }
        let pid =
            Pid::from_raw(self.id.pid).ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
        let signal = if force { Signal::KILL } else { Signal::TERM };
        match kill_process(pid, signal) {
            Ok(()) => Ok(()),
            Err(Errno::SRCH) => Err(io::Error::from(io::ErrorKind::NotFound)),
            Err(err) => Err(io::Error::from(err)),
        }
    }

    /// Waits up to `limit` and says whether the process has ended.
    pub fn has_ended_within(&self, limit: Duration) -> io::Result<bool> {
        sys::wait_process_exit(self.id.pid, limit)
    }
}
