//! Native macOS process listing, user lookup, and exit waiting via `libproc`,
//! `getpwuid_r`, `mach_timebase_info`, and `kqueue` (`EVFILT_PROC`).
//!
//! Zero subprocesses (`/bin/ps`) are spawned. Every `unsafe` block holds one
//! unsafe operation and carries a `SAFETY` comment.

use std::ffi::{CStr, c_char, c_int};
use std::io;
use std::mem;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::path::PathBuf;
use std::ptr;
use std::sync::OnceLock;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const MAX_PID_RETRIES: usize = 4;
const PROC_PIDPATHINFO_MAXSIZE: usize = 4096;

/// Immutable start-time identity of a running macOS process.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProcessIdentity {
    pub pid: i32,
    pub start_sec: u64,
    pub start_usec: u64,
}

/// Snapshot of one macOS process read via `proc_pidinfo(PROC_PIDTASKALLINFO)`.
#[derive(Debug, Clone, PartialEq)]
pub struct RawProcessInfo {
    pub pid: i32,
    pub uid: u32,
    pub name: String,
    pub command: String,
    pub resident_bytes: u64,
    pub cpu_total_ns: u64,
    pub start_sec: u64,
    pub start_usec: u64,
}

// libc marks Mach declarations deprecated in favour of the `mach2` crate; the
// system call is the same (matching `mach.rs`).
#[allow(deprecated)]
fn timebase_ratio() -> (u64, u64) {
    static RATIO: OnceLock<(u64, u64)> = OnceLock::new();
    *RATIO.get_or_init(|| {
        let mut info = libc::mach_timebase_info { numer: 1, denom: 1 };
        // SAFETY: `info` is a valid writable `mach_timebase_info` struct.
        let kr = unsafe { libc::mach_timebase_info(&mut info) };
        if kr == 0 && info.denom > 0 {
            (u64::from(info.numer), u64::from(info.denom))
        } else {
            (1, 1)
        }
    })
}

fn mach_ticks_to_ns(ticks: u64) -> u64 {
    let (numer, denom) = timebase_ratio();
    ((u128::from(ticks) * u128::from(numer)) / u128::from(denom)) as u64
}

fn c_char_array_to_string(buf: &[c_char]) -> String {
    let bytes: Vec<u8> = buf
        .iter()
        .take_while(|&&c| c != 0)
        .map(|&c| c as u8)
        .collect();
    String::from_utf8_lossy(&bytes).into_owned()
}

fn cstr_from_ptr(ptr: *const c_char) -> Option<String> {
    if ptr.is_null() {
        return None;
    }
    // SAFETY: `ptr` comes from a valid `libc::passwd` populated into our live
    // buffer by `getpwuid_r` and is NUL-terminated.
    let s = unsafe { CStr::from_ptr(ptr) };
    Some(s.to_string_lossy().into_owned())
}

/// Looks up `(username, home_dir)` for `uid` via thread-safe `getpwuid_r`.
pub fn user_account(uid: u32) -> (String, Option<PathBuf>) {
    let mut cap = 1024usize;
    for _ in 0..6 {
        let mut buf = vec![0u8; cap];
        // SAFETY: `libc::passwd` is a plain C struct of pointers and scalars;
        // zero-initializing before `getpwuid_r` writes it is sound.
        let mut pwd: libc::passwd = unsafe { mem::zeroed() };
        let mut result: *mut libc::passwd = ptr::null_mut();
        // SAFETY: `pwd`, `buf` (of length `cap`), and `result` are valid
        // writable buffers that outlive the `getpwuid_r` call.
        let rc = unsafe {
            libc::getpwuid_r(
                uid,
                &mut pwd,
                buf.as_mut_ptr().cast::<c_char>(),
                buf.len(),
                &mut result,
            )
        };
        if rc == libc::ERANGE {
            cap = cap.saturating_mul(2);
            continue;
        }
        if rc != 0 || result.is_null() {
            return (String::new(), None);
        }
        let name = cstr_from_ptr(pwd.pw_name).unwrap_or_default();
        let home = cstr_from_ptr(pwd.pw_dir)
            .filter(|dir| !dir.is_empty())
            .map(PathBuf::from);
        return (name, home);
    }
    (String::new(), None)
}

/// Returns the username for `uid`, or its decimal string if not in the directory.
pub fn username_for_uid(uid: u32) -> String {
    let (name, _) = user_account(uid);
    if name.is_empty() {
        uid.to_string()
    } else {
        name
    }
}

fn read_taskallinfo(pid: i32) -> io::Result<libc::proc_taskallinfo> {
    // SAFETY: `proc_taskallinfo` is a POD C struct of scalars and fixed arrays.
    let mut info: libc::proc_taskallinfo = unsafe { mem::zeroed() };
    let size = mem::size_of::<libc::proc_taskallinfo>() as c_int;
    // SAFETY: `info` is writable for `size` bytes matching `PROC_PIDTASKALLINFO`.
    let written = unsafe {
        libc::proc_pidinfo(
            pid,
            libc::PROC_PIDTASKALLINFO,
            0,
            (&raw mut info).cast(),
            size,
        )
    };
    if written <= 0 {
        let err = io::Error::last_os_error();
        return Err(if err.raw_os_error() == Some(0) {
            io::Error::from(io::ErrorKind::NotFound)
        } else {
            err
        });
    }
    if (written as usize) < mem::size_of::<libc::proc_taskallinfo>() {
        return Err(io::Error::from(io::ErrorKind::NotFound));
    }
    Ok(info)
}

fn read_pid_path(pid: i32) -> Option<String> {
    let mut buf = vec![0u8; PROC_PIDPATHINFO_MAXSIZE];
    // SAFETY: `buf` is writable for `buf.len()` bytes; `proc_pidpath` writes a
    // NUL-terminated path and returns its byte length (> 0 on success).
    let len = unsafe { libc::proc_pidpath(pid, buf.as_mut_ptr().cast(), buf.len() as u32) };
    if len <= 0 {
        return None;
    }
    let slice = &buf[..(len as usize).min(buf.len())];
    let end = slice.iter().position(|&b| b == 0).unwrap_or(slice.len());
    let text = String::from_utf8_lossy(&slice[..end]).into_owned();
    (!text.is_empty()).then_some(text)
}

fn list_all_pids() -> io::Result<Vec<i32>> {
    for _ in 0..MAX_PID_RETRIES {
        // SAFETY: passing null/0 queries the current PID count (not bytes).
        let estimated = unsafe { libc::proc_listallpids(ptr::null_mut(), 0) };
        if estimated <= 0 {
            return Err(io::Error::last_os_error());
        }
        let count = (estimated as usize).saturating_add(64);
        let mut pids = vec![0 as c_int; count];
        let buf_bytes = (pids.len() * mem::size_of::<c_int>()) as c_int;
        // SAFETY: `pids` is writable for `buf_bytes` bytes; returns PID count.
        let returned = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast(), buf_bytes) };
        if returned < 0 {
            return Err(io::Error::last_os_error());
        }
        let found = (returned as usize).min(pids.len());
        if found < pids.len() {
            pids.truncate(found);
            return Ok(pids);
        }
    }
    Err(io::Error::other("process table kept growing"))
}

/// Lists all readable macOS processes via `libproc` without spawning `/bin/ps`.
pub fn list_processes() -> io::Result<Vec<RawProcessInfo>> {
    let pids = list_all_pids()?;
    let mut rows = Vec::with_capacity(pids.len());
    for pid in pids {
        if pid <= 0 {
            continue;
        }
        let Ok(info) = read_taskallinfo(pid) else {
            continue;
        };
        let pbi_name = c_char_array_to_string(&info.pbsd.pbi_name);
        let name = if pbi_name.is_empty() {
            c_char_array_to_string(&info.pbsd.pbi_comm)
        } else {
            pbi_name
        };
        if name.is_empty() {
            continue;
        }
        let command = read_pid_path(pid).unwrap_or_else(|| name.clone());
        let ticks = info
            .ptinfo
            .pti_total_user
            .saturating_add(info.ptinfo.pti_total_system);
        rows.push(RawProcessInfo {
            pid,
            uid: info.pbsd.pbi_uid,
            name,
            command,
            resident_bytes: info.ptinfo.pti_resident_size,
            cpu_total_ns: mach_ticks_to_ns(ticks),
            start_sec: info.pbsd.pbi_start_tvsec,
            start_usec: info.pbsd.pbi_start_tvusec,
        });
    }
    Ok(rows)
}

/// Reads the immutable `(pid, start_sec, start_usec)` identity and name for
/// one running process. Returns `NotFound` if the PID does not exist.
pub fn process_identity(pid: i32) -> io::Result<(ProcessIdentity, String)> {
    if pid <= 0 {
        return Err(io::Error::from(io::ErrorKind::NotFound));
    }
    let info = read_taskallinfo(pid)?;
    let pbi_name = c_char_array_to_string(&info.pbsd.pbi_name);
    let name = if pbi_name.is_empty() {
        c_char_array_to_string(&info.pbsd.pbi_comm)
    } else {
        pbi_name
    };
    Ok((
        ProcessIdentity {
            pid,
            start_sec: info.pbsd.pbi_start_tvsec,
            start_usec: info.pbsd.pbi_start_tvusec,
        },
        name,
    ))
}

/// Waits up to `limit` for `pid` to exit using `kqueue(EVFILT_PROC, NOTE_EXIT)`.
/// Returns `Ok(true)` if the process exited (or was already gone).
pub fn wait_process_exit(pid: i32, limit: Duration) -> io::Result<bool> {
    if pid <= 0 {
        return Ok(true);
    }
    // SAFETY: `kqueue()` takes no arguments and returns a new owned fd or -1.
    let raw_kq = unsafe { libc::kqueue() };
    if raw_kq < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `raw_kq` is a fresh valid file descriptor owned exclusively here.
    let kq = unsafe { OwnedFd::from_raw_fd(raw_kq) };
    let change = libc::kevent {
        ident: pid as usize,
        filter: libc::EVFILT_PROC,
        flags: libc::EV_ADD | libc::EV_ONESHOT,
        fflags: libc::NOTE_EXIT,
        data: 0,
        udata: ptr::null_mut(),
    };
    let mut out = libc::kevent {
        ident: 0,
        filter: 0,
        flags: 0,
        fflags: 0,
        data: 0,
        udata: ptr::null_mut(),
    };
    let deadline = Instant::now() + limit;
    let mut registered = false;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let ts = libc::timespec {
            tv_sec: left.as_secs() as libc::time_t,
            tv_nsec: left.subsec_nanos() as libc::c_long,
        };
        let (changelist, nchanges) = if registered {
            (ptr::null(), 0)
        } else {
            (&raw const change, 1)
        };
        // SAFETY: `kq` is open, `changelist` is either null/0 or points to 1
        // valid `kevent`, `out` is writable for 1 event, and `ts` is valid.
        let n = unsafe { libc::kevent(kq.as_raw_fd(), changelist, nchanges, &mut out, 1, &ts) };
        if n > 0 {
            if (out.flags & libc::EV_ERROR) != 0 {
                let code = out.data as c_int;
                if code == libc::ESRCH {
                    return Ok(true);
                }
                return Err(io::Error::from_raw_os_error(code));
            }
            return Ok(true);
        }
        if n == 0 {
            return Ok(false);
        }
        let err = io::Error::last_os_error();
        if err.raw_os_error() == Some(libc::ESRCH) {
            return Ok(true);
        }
        if err.raw_os_error() == Some(libc::EINTR) {
            registered = true;
            if Instant::now() >= deadline {
                return Ok(false);
            }
            continue;
        }
        return Err(err);
    }
}

/// Host uptime in whole seconds computed from `sysctl kern.boottime`.
pub fn uptime_seconds() -> io::Result<u64> {
    let bytes = crate::sysctl_bytes("kern.boottime")?;
    if bytes.len() < 8 {
        return Err(io::Error::other("kern.boottime shorter than 8 bytes"));
    }
    let boot_sec = i64::from_ne_bytes(bytes[..8].try_into().unwrap_or([0; 8]));
    let now_sec = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(io::Error::other)?
        .as_secs();
    Ok(now_sec.saturating_sub(u64::try_from(boot_sec).unwrap_or(0)))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Risk: `libproc` struct layouts, `getpwuid_r` buffer sizing, or
    /// `kern.boottime` decoding could fail on live macOS.
    #[test]
    fn native_macos_process_and_user_readers_succeed_live() {
        let my_pid = std::process::id() as i32;
        let (id, name) = process_identity(my_pid).expect("current process identity");
        assert_eq!(id.pid, my_pid);
        assert!(id.start_sec > 0);
        assert!(!name.is_empty());

        let procs = list_processes().expect("list_processes");
        assert!(procs.iter().any(|p| p.pid == my_pid));

        // SAFETY: `getuid()` has no preconditions and cannot fail.
        let uid = unsafe { libc::getuid() };
        let (user, home) = user_account(uid);
        assert!(!user.is_empty());
        assert!(home.is_some());

        assert!(uptime_seconds().expect("uptime_seconds") > 0);
    }
}
