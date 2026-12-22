//! One running process, held so that a signal can never reach another one that was given the
//! same ID after it ended.

use std::io;
use std::os::fd::OwnedFd;
use std::time::{Duration, Instant};

use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::io::Errno;
use rustix::process::{Pid, PidfdFlags, Signal, pidfd_open, pidfd_send_signal};

pub struct ProcessHandle(OwnedFd);

impl ProcessHandle {
    /// Fails with `NotFound` when no process has this ID.
    pub fn open(pid: i64) -> io::Result<Self> {
        let pid = i32::try_from(pid).ok().and_then(Pid::from_raw);
        let pid = pid.ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
        match pidfd_open(pid, PidfdFlags::empty()) {
            Ok(handle) => Ok(Self(handle)),
            Err(Errno::SRCH) => Err(io::ErrorKind::NotFound.into()),
            Err(error) => Err(error.into()),
        }
    }

    /// Asks the process to end, or with `force` ends it.
    pub fn signal(&self, force: bool) -> io::Result<()> {
        let signal = if force { Signal::KILL } else { Signal::TERM };
        match pidfd_send_signal(&self.0, signal) {
            Err(Errno::SRCH) => Err(io::ErrorKind::NotFound.into()),
            result => Ok(result?),
        }
    }

    /// Waits up to `limit` and says whether the process has ended.
    pub fn has_ended_within(&self, limit: Duration) -> io::Result<bool> {
        let until = Instant::now() + limit;
        loop {
            let left = until.saturating_duration_since(Instant::now());
            let left = Timespec::try_from(left).map_err(io::Error::other)?;
            let mut fds = [PollFd::new(&self.0, PollFlags::IN)];
            match poll(&mut fds, Some(&left)) {
                Ok(ready) => return Ok(ready > 0),
                Err(Errno::INTR) => {}
                Err(error) => return Err(error.into()),
            }
        }
    }
}
