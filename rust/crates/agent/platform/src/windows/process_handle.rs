//! One running Windows process held by an open Win32 `HANDLE` so PID reuse
//! cannot redirect termination to another process.

use std::io;
use std::time::Duration;

use labtether_agent_windows_sys as sys;

pub struct ProcessHandle(sys::WindowsProcessHandle);

impl ProcessHandle {
    /// Fails with `NotFound` when no process has this ID.
    pub fn open(pid: i64) -> io::Result<Self> {
        let pid = u32::try_from(pid)
            .ok()
            .filter(|&p| p > 0)
            .ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
        sys::WindowsProcessHandle::open(pid).map(Self)
    }

    /// Terminates the pinned Windows process.
    pub fn signal(&self, _force: bool) -> io::Result<()> {
        self.0.terminate()
    }

    /// Waits up to `limit` for the process handle to become signaled.
    pub fn has_ended_within(&self, limit: Duration) -> io::Result<bool> {
        self.0.wait_exit(limit)
    }
}
