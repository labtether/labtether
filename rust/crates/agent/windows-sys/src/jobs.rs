//! Win32 job objects: a program together with everything it starts.

use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::process::Child;
use std::ptr;

use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, TerminateJobObject,
};

/// The exit code of a program that was ended, as `Child::kill` gives it.
const ENDED: u32 = 1;

/// A started program and its descendants. Dropping it ends nothing.
#[derive(Debug)]
pub struct ProcessJob(OwnedHandle);

impl ProcessJob {
    /// Programs that `child` started before this call are not in the job.
    pub fn around(child: &Child) -> io::Result<Self> {
        // SAFETY: both pointers may be null: default security and no name.
        let raw = unsafe { CreateJobObjectW(ptr::null(), ptr::null()) };
        if raw.is_null() {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: `raw` is a new handle that nothing else owns or closes.
        let job = unsafe { OwnedHandle::from_raw_handle(raw) };
        // SAFETY: both handles are open for as long as `job` and `child` are borrowed here.
        let assigned =
            unsafe { AssignProcessToJobObject(job.as_raw_handle(), child.as_raw_handle()) };
        if assigned == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(job))
    }

    /// Ends every program in the job.
    pub fn end(&self) -> io::Result<()> {
        // SAFETY: `self.0` is an open job handle with all rights.
        if unsafe { TerminateJobObject(self.0.as_raw_handle(), ENDED) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}
