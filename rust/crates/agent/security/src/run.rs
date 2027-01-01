//! The one entry point that starts a process: Go's `NewCommandContext` with
//! `CaptureCombinedOutput` or `CaptureOutput`, plus the process-group stop
//! of the Go agent's remote command path (`exec_capture.go`).

#[cfg(unix)]
use std::os::unix::process::{CommandExt, ExitStatusExt};
#[cfg(windows)]
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
#[cfg(unix)]
use std::sync::mpsc::{RecvTimeoutError, channel};
#[cfg(unix)]
use std::thread;
use std::time::Duration;
#[cfg(windows)]
use std::time::Instant;

use labtether_agent_config::gopath;
#[cfg(unix)]
use labtether_agent_platform::process;
use labtether_agent_platform::{LookPathError, look_path};
#[cfg(windows)]
use labtether_agent_windows_sys::ProcessJob;

#[cfg(windows)]
use crate::capture::spawn_windows_reader;
#[cfg(unix)]
use crate::capture::{join, spawn_reader};
use crate::capture::{reader_channel, wait_for_readers};
use crate::error::Refusal;
use crate::gotext::quote;
use crate::lists::{COMMAND_STDERR_CAPTURE_LIMIT, DEFAULT_COMMAND_OUTPUT_LIMIT};
use crate::policy::CommandPolicy;
use crate::readonly::add_args;
use crate::stop::CommandStop;

/// Which output is kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Capture {
    /// Go's `CaptureCombinedOutput`: stdout and stderr share one pipe, in
    /// the order the command wrote them.
    Combined,
    /// Go's `CaptureOutput`: stdout up to the limit, stderr up to 64 KiB.
    Stdout,
}

/// The default [`RunRequest::wait_delay`], the Go agent's remote command
/// value (`remoteCommandOutputDrainTimeout`).
pub const DEFAULT_WAIT_DELAY: Duration = Duration::from_secs(1);

/// A command to start. Build with [`RunRequest::new`] and adjust fields.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunRequest {
    /// A bare name looked up in the agent's `PATH`, or a path.
    pub program: String,
    pub args: Vec<String>,
    pub capture: Capture,
    /// Bytes of output kept (Go's `DefaultCommandOutputLimit`, 8 MiB).
    pub output_limit: usize,
    /// Go's context deadline. When it passes, the command's whole process
    /// group gets SIGKILL. `None` waits as long as the command runs.
    pub timeout: Option<Duration>,
    /// Go's `exec.Cmd.WaitDelay`: how long to wait for the output pipes to
    /// close after the command ends; then the pipes are closed and
    /// `output_held` is set. 1 s by default, as Go's remote command path.
    /// `None` waits until every descendant holding a pipe has ended, which
    /// can be forever (a started daemon); after a timeout the wait is
    /// bounded by [`DEFAULT_WAIT_DELAY`] even then.
    pub wait_delay: Option<Duration>,
    /// Variables set for this command on top of the sanitized environment;
    /// a name already there gets this value. Empty by default.
    pub env_overrides: Vec<(String, String)>,
    /// Working directory for the started command. `None` inherits the agent's.
    pub current_dir: Option<PathBuf>,
}

impl RunRequest {
    /// Combined output, the 8 MiB limit, no timeout, a 1 s wait delay.
    pub fn new(
        program: impl Into<String>,
        args: impl IntoIterator<Item = impl Into<String>>,
    ) -> Self {
        Self {
            program: program.into(),
            args: args.into_iter().map(Into::into).collect(),
            capture: Capture::Combined,
            output_limit: DEFAULT_COMMAND_OUTPUT_LIMIT,
            timeout: None,
            wait_delay: Some(DEFAULT_WAIT_DELAY),
            env_overrides: Vec::new(),
            current_dir: None,
        }
    }
}

/// A command that started and ended.
#[derive(Debug)]
pub struct Finished {
    /// Combined output, or stdout, at most the limit.
    pub output: Vec<u8>,
    /// With [`Capture::Stdout`], stderr up to 64 KiB; otherwise empty.
    pub stderr: Vec<u8>,
    /// Output went past the limit and was cut (Go's `ErrCommandOutputLimit`).
    pub truncated: bool,
    pub status: ExitStatus,
    /// The timeout passed and the process group was stopped.
    pub timed_out: bool,
    /// A [`CommandStop`] ended it.
    pub stopped: bool,
    /// A pipe was still open when `wait_delay` ran out (Go's
    /// `exec.ErrWaitDelay`): a descendant still holds the command's output.
    pub output_held: bool,
}

impl Finished {
    /// True where Go's helpers return no error.
    pub fn succeeded(&self) -> bool {
        self.status.success()
            && !self.truncated
            && !self.timed_out
            && !self.stopped
            && !self.output_held
    }

    /// The signal that ended the command, if one did.
    pub fn signal(&self) -> Option<i32> {
        #[cfg(unix)]
        {
            self.status.signal()
        }
        #[cfg(not(unix))]
        {
            None
        }
    }
}

/// Why a command did not run to an end.
#[derive(Debug, thiserror::Error)]
pub enum RunError {
    #[error(transparent)]
    Refused(#[from] Refusal),
    #[error("command output limit must be positive")]
    InvalidLimit,
    #[error("exec: {}: executable file not found in $PATH", quote(.0))]
    NotFound(String),
    #[error("exec: {}: cannot run executable found relative to current directory", quote(.0))]
    RelativeToCurrentDir(String),
    #[error("{0}")]
    Start(std::io::Error),
    #[error("{0}")]
    Wait(std::io::Error),
}

impl CommandPolicy {
    /// Go's `NewValidatedShellCommandContext`: checks a command line against
    /// the shell rules and returns it as a request. [`CommandPolicy::run`]
    /// then checks the program against the exec rules, as Go does.
    pub fn command_line_request(&self, line: &str) -> Result<RunRequest, Refusal> {
        let mut args = self.validate_shell_command(line)?;
        let program = args.remove(0);
        Ok(RunRequest::new(program, args))
    }

    /// Starts `request` and waits for it. This is the only way the agent
    /// starts a process. Before anything starts, the program is checked
    /// against the exec rules; a full path starts the file `PATH` finds for
    /// its name, under the name as given. The command gets the sanitized environment,
    /// no stdin, and its own process group. It blocks the calling thread;
    /// async callers use `spawn_blocking`.
    pub fn run(&self, request: &RunRequest) -> Result<Finished, RunError> {
        self.start_and_wait(request, None)
    }

    /// Like [`CommandPolicy::run`], and ends the command when `stop` says so.
    pub fn run_until(
        &self,
        request: &RunRequest,
        stop: &CommandStop,
    ) -> Result<Finished, RunError> {
        self.start_and_wait(request, Some(stop))
    }

    fn start_and_wait(
        &self,
        request: &RunRequest,
        stop: Option<&CommandStop>,
    ) -> Result<Finished, RunError> {
        let command = self.command(request)?;
        spawn_and_wait(
            command,
            request.capture,
            request.output_limit,
            request.timeout,
            request.wait_delay,
            stop,
        )
    }

    /// Runs a fixed-table host power executable with the sanitized child
    /// environment, bypassing the exec allowlist just as Go's
    /// `execPowerCommandRunner` (`internal/agentcore/power_backend.go`) does:
    /// shutdown tools are not on the allowlist, and a custom list without
    /// `systemctl` must not stop reboots. `executable` must be an absolute
    /// path from a closed platform table, never a value from a Hub message.
    pub fn run_fixed_power_command(
        &self,
        executable: &Path,
        args: &[&str],
        timeout: Duration,
    ) -> Result<Finished, RunError> {
        if !executable.is_absolute() {
            return Err(RunError::Start(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "power executable path must be absolute",
            )));
        }
        // The one place a process is built (see rust/clippy.toml).
        #[allow(clippy::disallowed_methods)]
        let mut command = Command::new(executable);
        command
            .args(args)
            .env_clear()
            .envs(self.child_env.iter().map(|(key, value)| (key, value)))
            .stdin(Stdio::null());
        #[cfg(unix)]
        command.process_group(0);
        #[cfg(windows)]
        command.creation_flags(WINDOWS_CREATE_NO_WINDOW);
        spawn_and_wait(
            command,
            Capture::Combined,
            DEFAULT_COMMAND_OUTPUT_LIMIT,
            Some(timeout),
            Some(DEFAULT_WAIT_DELAY),
            None,
        )
    }

    /// The checked command for `request`, not started: the program checked
    /// against the exec rules and found, the sanitized environment, no
    /// stdin, its own process group.
    pub(crate) fn command(&self, request: &RunRequest) -> Result<Command, RunError> {
        let checked = self.resolve_exec_program(&request.program)?;
        if request.output_limit == 0 {
            return Err(RunError::InvalidLimit);
        }
        let path = match checked {
            Some(path) => path,
            None => self.resolve(&request.program)?,
        };
        // The one place a process is built (see rust/clippy.toml).
        #[allow(clippy::disallowed_methods)]
        let mut command = Command::new(path);
        #[cfg(unix)]
        command.arg0(&request.program);
        add_args(&mut command, &request.program, &request.args);
        command
            .env_clear()
            .envs(self.child_env.iter().map(|(key, value)| (key, value)))
            .envs(
                request
                    .env_overrides
                    .iter()
                    .map(|(key, value)| (key, value)),
            )
            .stdin(Stdio::null());
        #[cfg(unix)]
        command.process_group(0);
        #[cfg(windows)]
        command.creation_flags(WINDOWS_CREATE_NO_WINDOW);
        if let Some(dir) = &request.current_dir {
            command.current_dir(dir);
        }
        Ok(command)
    }

    /// Go's `exec.Command` lookup: only a bare name (its own `Base`) is
    /// looked up in the agent's `PATH`; anything else is used as given.
    pub(crate) fn resolve(&self, program: &str) -> Result<PathBuf, RunError> {
        if program.contains(['/', '\\']) || gopath::base(program) != program {
            return Ok(PathBuf::from(program));
        }
        look_path(program, &self.search_path).map_err(|error| match error {
            LookPathError::NotFound => RunError::NotFound(program.to_owned()),
            LookPathError::RelativeToCurrentDir => {
                RunError::RelativeToCurrentDir(program.to_owned())
            }
        })
    }
}

#[cfg(windows)]
const WINDOWS_CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[cfg(unix)]
const SIGKILL: i32 = 9;

#[cfg(unix)]
fn spawn_and_wait(
    mut command: Command,
    capture: Capture,
    output_limit: usize,
    timeout: Option<Duration>,
    wait_delay: Option<Duration>,
    stop: Option<&CommandStop>,
) -> Result<Finished, RunError> {
    // Dropping `cancel_tx` stops every reader still waiting on a pipe.
    // Both ends are close-on-exec, so the command never inherits them.
    let (cancel, cancel_tx) = std::io::pipe().map_err(RunError::Start)?;
    let cancel_out = cancel.try_clone().map_err(RunError::Start)?;
    let cancel_err = cancel.try_clone().map_err(RunError::Start)?;
    drop(cancel);
    let (done, done_rx) = reader_channel();
    let (output, stderr, readers);
    let mut child;
    match capture {
        Capture::Combined => {
            let (reader, writer) = std::io::pipe().map_err(RunError::Start)?;
            let writer_err = writer.try_clone().map_err(RunError::Start)?;
            command.stdout(writer).stderr(writer_err);
            child = command.spawn().map_err(RunError::Start)?;
            // The command holds the pipe's write ends; drop them so the
            // reader sees the end once the child and its descendants do.
            drop(command);
            output = spawn_reader(reader, output_limit, cancel_out, &done);
            stderr = None;
            readers = 1;
        }
        Capture::Stdout => {
            command.stdout(Stdio::piped()).stderr(Stdio::piped());
            child = command.spawn().map_err(RunError::Start)?;
            drop(command);
            let out = child.stdout.take().ok_or_else(missing_pipe)?;
            let err = child.stderr.take().ok_or_else(missing_pipe)?;
            output = spawn_reader(out, output_limit, cancel_out, &done);
            stderr = Some(spawn_reader(
                err,
                COMMAND_STDERR_CAPTURE_LIMIT,
                cancel_err,
                &done,
            ));
            readers = 2;
        }
    }

    let watched = stop.map(|stop| stop.watch(child.id()));
    let mut waiter = None;
    let timed_out = match timeout {
        None => {
            let _ = process::wait_ended(child.id());
            false
        }
        Some(timeout) => {
            let pid = child.id();
            let (ended, ended_rx) = channel();
            waiter = Some(thread::spawn(move || {
                let _ = process::wait_ended(pid);
                let _ = ended.send(());
            }));
            let expired = matches!(
                ended_rx.recv_timeout(timeout),
                Err(RecvTimeoutError::Timeout)
            );
            if expired && process::kill_group(pid).is_err() {
                let _ = child.kill();
            }
            expired
        }
    };
    // Join the waiter before the child is reaped: it waits on the child's
    // process ID, which stays reserved only until then.
    if let Some(waiter) = waiter {
        let _ = waiter.join();
    }
    drop(watched);
    let status = child.wait();
    let killed = status
        .as_ref()
        .is_ok_and(|status| status.signal() == Some(SIGKILL));
    let stopped = killed && !timed_out && stop.is_some_and(CommandStop::is_stopped);
    // After a timeout or a stop a descendant that left the group (setsid) can still
    // hold a pipe, so the drain is always bounded then.
    let bound = if timed_out || stopped {
        Some(wait_delay.unwrap_or(DEFAULT_WAIT_DELAY))
    } else {
        wait_delay
    };
    let closed = wait_for_readers(&done_rx, readers, bound);
    // Stop the readers still waiting and join them, so no thread (and no
    // output buffer) outlives this call.
    drop(cancel_tx);
    let output = join(output);
    let stderr = stderr.map(join);
    let status = status.map_err(RunError::Wait)?;
    Ok(Finished {
        truncated: output.truncated(),
        output: output.bytes().to_vec(),
        stderr: stderr.map(|s| s.bytes().to_vec()).unwrap_or_default(),
        status,
        timed_out,
        stopped,
        output_held: !closed,
    })
}

#[cfg(windows)]
fn spawn_and_wait(
    mut command: Command,
    capture: Capture,
    output_limit: usize,
    timeout: Option<Duration>,
    wait_delay: Option<Duration>,
    stop: Option<&CommandStop>,
) -> Result<Finished, RunError> {
    let (done, done_rx) = reader_channel();
    let (output, stderr, readers);
    let mut child;
    match capture {
        Capture::Combined => {
            let (reader, writer) = std::io::pipe().map_err(RunError::Start)?;
            let writer_err = writer.try_clone().map_err(RunError::Start)?;
            command.stdout(writer).stderr(writer_err);
            child = command.spawn().map_err(RunError::Start)?;
            drop(command);
            output = spawn_windows_reader(reader, output_limit, &done);
            stderr = None;
            readers = 1;
        }
        Capture::Stdout => {
            command.stdout(Stdio::piped()).stderr(Stdio::piped());
            child = command.spawn().map_err(RunError::Start)?;
            drop(command);
            let out = child.stdout.take().ok_or_else(missing_pipe)?;
            let err = child.stderr.take().ok_or_else(missing_pipe)?;
            output = spawn_windows_reader(out, output_limit, &done);
            stderr = Some(spawn_windows_reader(
                err,
                COMMAND_STDERR_CAPTURE_LIMIT,
                &done,
            ));
            readers = 2;
        }
    }

    // Without a job only the command itself can be ended.
    let job = ProcessJob::around(&child).ok();
    let deadline = timeout.map(|limit| Instant::now() + limit);
    let (mut timed_out, mut stopped) = (false, false);
    let status = if deadline.is_none() && stop.is_none() {
        child.wait().map_err(RunError::Wait)?
    } else {
        loop {
            if let Some(status) = child.try_wait().map_err(RunError::Wait)? {
                break status;
            }
            let now = Instant::now();
            timed_out = deadline.is_some_and(|deadline| now >= deadline);
            stopped = !timed_out && stop.is_some_and(CommandStop::is_stopped);
            if timed_out || stopped {
                end_with_children(job.as_ref(), &mut child);
                break child.wait().map_err(RunError::Wait)?;
            }
            let left = deadline.map(|deadline| deadline.saturating_duration_since(now));
            let step = Duration::from_millis(20);
            std::thread::sleep(left.map_or(step, |left| left.min(step)));
        }
    };

    let bound = if timed_out || stopped {
        Some(wait_delay.unwrap_or(DEFAULT_WAIT_DELAY))
    } else {
        wait_delay
    };
    let closed = wait_for_readers(&done_rx, readers, bound);
    let output = output.finish(closed);
    let stderr = stderr.map(|s| s.finish(closed));
    Ok(Finished {
        truncated: output.truncated(),
        output: output.bytes().to_vec(),
        stderr: stderr.map(|s| s.bytes().to_vec()).unwrap_or_default(),
        status,
        timed_out,
        stopped,
        output_held: !closed,
    })
}

/// Ends the command and the programs it started.
#[cfg(windows)]
fn end_with_children(job: Option<&ProcessJob>, child: &mut std::process::Child) {
    if !job.is_some_and(|job| job.end().is_ok()) {
        let _ = child.kill();
    }
}

fn missing_pipe() -> RunError {
    RunError::Start(std::io::Error::other("command pipe missing"))
}
