//! Process control for the commands the agent starts, through safe system
//! calls. The security crate starts each command in its own process group;
//! these calls let it wait for the command and stop the whole group, as the
//! Go agent's remote command path does (`exec_process_group_unix.go`), and
//! stop reading a command's output pipe on request.

use std::io;
use std::os::fd::BorrowedFd;
use std::path::PathBuf;

use rustix::event::{PollFd, PollFlags, poll};
use rustix::io::Errno;
use rustix::process::{
    Pid, Signal, WaitId, WaitIdOptions, geteuid, getuid, kill_process as sys_kill,
    kill_process_group, waitid,
};

fn to_pid(raw: u32) -> io::Result<Pid> {
    i32::try_from(raw)
        .ok()
        .and_then(Pid::from_raw)
        .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))
}

/// Blocks until the child `pid` has ended, without reaping it. The process
/// ID, and with it the process group ID, stay reserved until the owner of
/// the child reaps it, so a later [`kill_group`] cannot reach a stranger.
pub fn wait_ended(pid: u32) -> io::Result<()> {
    let pid = to_pid(pid)?;
    loop {
        match waitid(
            WaitId::Pid(pid),
            WaitIdOptions::EXITED | WaitIdOptions::NOWAIT,
        ) {
            Ok(_) => return Ok(()),
            Err(Errno::INTR) => continue,
            Err(error) => return Err(error.into()),
        }
    }
}

/// Sends SIGKILL to every process in the group led by `pgid`. A group that
/// is already gone counts as stopped.
pub fn kill_group(pgid: u32) -> io::Result<()> {
    match kill_process_group(to_pid(pgid)?, Signal::KILL) {
        Ok(()) | Err(Errno::SRCH) => Ok(()),
        Err(error) => Err(error.into()),
    }
}

/// Go's `KillProcess` (`internal/agentcore/system/process_kill_unix.go`):
/// sends `SIGTERM` (default when empty), `SIGKILL`, `SIGINT`, or `SIGHUP` to
/// `pid`. Rejects any other signal name.
pub fn kill_process(pid: i64, signal: &str) -> Result<(), String> {
    let (sig, sig_name) = match signal {
        "SIGKILL" => (Signal::KILL, "killed"),
        "SIGINT" => (Signal::INT, "interrupt"),
        "SIGHUP" => (Signal::HUP, "hangup"),
        "SIGTERM" | "" => (Signal::TERM, "terminated"),
        other => return Err(format!("unsupported signal: {other:?}")),
    };
    let Some(target) = i32::try_from(pid).ok().and_then(Pid::from_raw) else {
        return Err(format!(
            "kill pid {pid} signal {sig_name}: {}",
            io::Error::from(Errno::SRCH)
        ));
    };
    sys_kill(target, sig).map_err(|errno| {
        format!(
            "kill pid {pid} signal {sig_name}: {}",
            io::Error::from(errno)
        )
    })
}

/// What woke a reader in [`wait_readable`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Readiness {
    /// The pipe has data or has reached its end; a read will not block.
    Data,
    /// The cancel pipe was written to or its write end was closed.
    Cancelled,
}

/// Blocks until `pipe` can be read without blocking or `cancel` signals.
/// A cancel wins over pending data, so a reader stops at once.
pub fn wait_readable(pipe: BorrowedFd<'_>, cancel: BorrowedFd<'_>) -> io::Result<Readiness> {
    loop {
        let mut fds = [
            PollFd::from_borrowed_fd(pipe, PollFlags::IN),
            PollFd::from_borrowed_fd(cancel, PollFlags::IN),
        ];
        match poll(&mut fds, None) {
            Ok(_) => {}
            Err(Errno::INTR) => continue,
            Err(error) => return Err(error.into()),
        }
        if !fds[1].revents().is_empty() {
            return Ok(Readiness::Cancelled);
        }
        if !fds[0].revents().is_empty() {
            return Ok(Readiness::Data);
        }
    }
}

/// Returns the current effective user ID (`geteuid`).
pub fn current_euid() -> u32 {
    geteuid().as_raw()
}

/// Returns `(username, home_dir)` for the current real user.
/// On Linux reads `/etc/passwd`; on macOS queries OpenDirectory via `getpwuid_r`.
/// `HOME` env takes priority for the home directory, matching Go's `os.UserHomeDir`.
pub fn current_user_account() -> (String, Option<PathBuf>) {
    let uid = getuid().as_raw();
    #[cfg(target_os = "macos")]
    let (username, dir_home) = labtether_agent_macos_sys::user_account(uid);
    #[cfg(target_os = "linux")]
    let (username, dir_home) = {
        let passwd = std::fs::read_to_string("/etc/passwd").unwrap_or_default();
        parse_passwd_for_uid(&passwd, uid)
    };
    let env_home = std::env::var_os("HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from);
    (username, env_home.or(dir_home))
}

/// Returns the session ID (`sid`) of `pid`, or `None` when unavailable.
pub fn session_of(pid: u32) -> Option<u32> {
    #[cfg(target_os = "linux")]
    {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        let (_, rest) = stat.rsplit_once(')')?;
        rest.split_whitespace().nth(3)?.parse().ok()
    }
    #[cfg(target_os = "macos")]
    {
        let target = i32::try_from(pid).ok().and_then(Pid::from_raw)?;
        let sid = rustix::process::getsid(Some(target)).ok()?;
        u32::try_from(sid.as_raw_nonzero().get()).ok()
    }
}

#[cfg(target_os = "linux")]
fn parse_passwd_for_uid(passwd: &str, uid: u32) -> (String, Option<PathBuf>) {
    for line in passwd.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut fields = line.split(':');
        let Some(name) = fields.next() else {
            continue;
        };
        let _pw = fields.next();
        let Some(uid_str) = fields.next() else {
            continue;
        };
        let Ok(parsed_uid) = uid_str.parse::<u32>() else {
            continue;
        };
        if parsed_uid != uid {
            continue;
        }
        let _gid = fields.next();
        let _gecos = fields.next();
        let home = fields
            .next()
            .filter(|dir| !dir.is_empty())
            .map(PathBuf::from);
        return (name.to_owned(), home);
    }
    (String::new(), None)
}
