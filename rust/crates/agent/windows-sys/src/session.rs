//! Which session has the screen of this device, who is in it, and whether it is locked.

use std::io;
use std::os::windows::io::{AsRawHandle, BorrowedHandle};
use std::ptr::null_mut;

use windows_sys::Win32::System::Pipes::GetNamedPipeServerSessionId;
use windows_sys::Win32::System::RemoteDesktop::{
    ProcessIdToSessionId, WTS_CURRENT_SERVER_HANDLE, WTS_INFO_CLASS, WTS_SESSIONSTATE_LOCK,
    WTSFreeMemory, WTSGetActiveConsoleSessionId, WTSINFOEXW, WTSQuerySessionInformationW,
    WTSSessionInfoEx, WTSUserName,
};

/// What Windows answers while the screen moves from one session to another.
const NO_SESSION: u32 = u32::MAX;

/// The session at the screen and the keyboard of this device.
pub fn active() -> Option<u32> {
    // SAFETY: the call takes nothing and only returns a number.
    let session = unsafe { WTSGetActiveConsoleSessionId() };
    (session != NO_SESSION).then_some(session)
}

/// Whether somebody is signed in there. The login screen has a session without a name.
pub fn has_person(session: u32) -> bool {
    let Ok(name) = Answer::ask(session, WTSUserName) else {
        return false;
    };
    // At least one letter and the end of the text.
    name.bytes > 2
}

pub fn is_locked(session: u32) -> io::Result<bool> {
    let answer = Answer::ask(session, WTSSessionInfoEx)?;
    if (answer.bytes as usize) < size_of::<WTSINFOEXW>() {
        return Err(io::Error::other("Windows does not know this session"));
    }
    // SAFETY: Windows filled the memory with this structure, whose size was checked above, and
    // it stays until `answer` is dropped.
    let info = unsafe { answer.memory.cast::<WTSINFOEXW>().read_unaligned() };
    if info.Level != 1 {
        return Err(io::Error::other("Windows does not know this session"));
    }
    // SAFETY: at level 1 this is the part of the union that Windows filled.
    let level1 = unsafe { info.Data.WTSInfoExLevel1 };
    Ok(level1.SessionFlags as u32 == WTS_SESSIONSTATE_LOCK)
}

/// The session of this program.
pub fn own() -> io::Result<u32> {
    let mut session = 0;
    // SAFETY: `session` is a number that Windows writes to during the call.
    let done = unsafe { ProcessIdToSessionId(std::process::id(), &mut session) };
    if done == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(session)
}

/// The session of the program that listens on a pipe.
pub fn of_pipe_server(pipe: BorrowedHandle<'_>) -> io::Result<u32> {
    let mut session = 0;
    // SAFETY: the handle is open for as long as it is borrowed, and `session` is a number that
    // Windows writes to during the call.
    let done = unsafe { GetNamedPipeServerSessionId(pipe.as_raw_handle(), &mut session) };
    if done == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(session)
}

/// Memory of Windows with an answer about a session.
struct Answer {
    memory: *mut u16,
    bytes: u32,
}

impl Answer {
    fn ask(session: u32, question: WTS_INFO_CLASS) -> io::Result<Self> {
        let mut answer = Self {
            memory: null_mut(),
            bytes: 0,
        };
        // SAFETY: Windows writes the address and the size of its answer to the two fields, which
        // live across the call.
        let done = unsafe {
            WTSQuerySessionInformationW(
                WTS_CURRENT_SERVER_HANDLE,
                session,
                question,
                &mut answer.memory,
                &mut answer.bytes,
            )
        };
        if done == 0 || answer.memory.is_null() {
            return Err(io::Error::last_os_error());
        }
        Ok(answer)
    }
}

impl Drop for Answer {
    fn drop(&mut self) {
        if !self.memory.is_null() {
            // SAFETY: the memory came from `WTSQuerySessionInformationW` and is freed once.
            unsafe { WTSFreeMemory(self.memory.cast()) };
        }
    }
}
