//! Active terminal session backend, output streaming, and shell detection
//! across Linux, macOS (POSIX PTY + tmux), and Windows (ConPTY).

use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::Duration;

use data_encoding::BASE64;
use labtether_agent_core::ReplySink;
use labtether_agent_platform::look_path;
use labtether_agent_platform::process::current_user_account;
use labtether_agent_security::{CommandPolicy, PtyKiller, PtyMasterHandle, RunRequest};
use labtether_protocol::{
    MSG_TERMINAL_CLOSED, MSG_TERMINAL_DATA, MSG_TERMINAL_PROBED, MSG_TERMINAL_STARTED, Message,
    TerminalCloseData, TerminalDataPayload, TerminalProbeResponse, TerminalStartData,
    TerminalStartedData,
};

use super::serial::{SerialControl, start_serial_backend};
use super::shell_end::Shell;
use super::stream_input::StreamInputWriter;
#[cfg(unix)]
use super::tmux_protocol::tmux_start_args;
#[cfg(unix)]
use super::tmux_start::{
    TmuxControlStartError, TmuxControlStartOptions, start_tmux_control_terminal,
};
#[cfg(unix)]
use super::tmux_terminal::TmuxControlTerminal;

pub const TERMINAL_OUTPUT_CHUNK_BYTES: usize = 4096;
pub const TERMINAL_OUTPUT_DRAIN_TIMEOUT: Duration = Duration::from_secs(2);
pub const TERMINAL_SHELL_EXITED_REASON: &str = "shell exited";
pub const TERMINAL_TMUX_DETACHED_REASON: &str = "tmux client detached";
pub const TERMINAL_REPORTS_TMUX_DETACH_META: &str = "terminal_reports_tmux_detach";

pub fn clamp_u16(value: i64) -> u16 {
    if value <= 0 {
        0
    } else if value > i64::from(u16::MAX) {
        u16::MAX
    } else {
        value as u16
    }
}

pub enum BackendControl {
    Pty {
        master: PtyMasterHandle,
        killer: PtyKiller,
        shell: Shell,
    },
    #[cfg(unix)]
    TmuxControl {
        terminal: Arc<TmuxControlTerminal>,
    },
    Serial(SerialControl),
}

impl BackendControl {
    pub fn resize(&self, cols: u16, rows: u16) {
        match self {
            Self::Pty { master, .. } => {
                master.resize(cols, rows);
            }
            #[cfg(unix)]
            Self::TmuxControl { terminal } => terminal.resize(cols, rows),
            Self::Serial(_) => {}
        }
    }

    pub fn send_break(&self) {
        if let Self::Serial(serial) = self {
            serial.send_break();
        }
    }

    pub fn close_streams(&self) {
        match self {
            Self::Pty { master, .. } => master.close(),
            #[cfg(unix)]
            Self::TmuxControl { terminal } => terminal.close(),
            Self::Serial(serial) => serial.close(),
        }
    }

    /// The program in front of the terminal, while its streams are open.
    fn front_group(&self) -> Option<u32> {
        match self {
            Self::Pty { master, .. } => master.front_group(),
            #[cfg(unix)]
            Self::TmuxControl { .. } => None,
            Self::Serial(_) => None,
        }
    }

    fn kill(&self, front: Option<u32>) {
        match self {
            Self::Pty { killer, shell, .. } => {
                if shell.is_running() {
                    killer.kill();
                    shell.stop_later(front);
                }
            }
            #[cfg(unix)]
            Self::TmuxControl { terminal } => terminal.close(),
            Self::Serial(serial) => serial.close(),
        }
    }
}

/// Active running terminal session.
pub struct TerminalSession {
    pub session_id: String,
    pub input_writer: StreamInputWriter,
    pub backend: BackendControl,
    closed: AtomicBool,
}

impl TerminalSession {
    pub fn new(
        session_id: String,
        input_writer: StreamInputWriter,
        backend: BackendControl,
    ) -> Arc<Self> {
        Arc::new(Self {
            session_id,
            input_writer,
            backend,
            closed: AtomicBool::new(false),
        })
    }

    pub fn close(&self) {
        if self.closed.swap(true, Ordering::AcqRel) {
            return;
        }
        self.input_writer.close();
        self.backend.close_streams();
    }

    pub fn terminate(&self) {
        let front = self.backend.front_group();
        self.close();
        self.backend.kill(front);
    }
}

pub struct StartedBackend {
    pub reader: Box<dyn Read + Send>,
    pub writer: Box<dyn std::io::Write + Send>,
    pub backend: BackendControl,
    pub waiter: Box<dyn FnOnce() + Send>,
    pub output_chunk: usize,
    pub drain_timeout: Duration,
    pub tmux_attached: bool,
    pub attached_tmux_path: Option<String>,
}

/// Starts either tmux control mode / PTY fallback (Unix) or a plain PTY shell.
pub fn start_backend(
    policy: &CommandPolicy,
    req: &TerminalStartData,
    tmux_env: &[(String, String)],
    cancelled: &AtomicBool,
) -> Result<StartedBackend, String> {
    if !req.serial_device.trim().is_empty() {
        return start_serial_backend(&req.serial_device, req.baud_rate);
    }
    let cols = clamp_u16(if req.cols > 0 { req.cols } else { 120 });
    let rows = clamp_u16(if req.rows > 0 { req.rows } else { 40 });
    let start_dir = terminal_start_dir();

    #[cfg(unix)]
    if req.use_tmux && !req.tmux_session.is_empty() {
        if let Ok(tmux_path_buf) = look_path("tmux", policy.search_path()) {
            let tmux_path = tmux_path_buf.to_string_lossy().into_owned();
            let opts = TmuxControlStartOptions {
                tmux_path: &tmux_path,
                session: &req.tmux_session,
                dir: &start_dir,
                cols,
                rows,
                extra_env: tmux_env,
                cancelled,
            };
            match start_tmux_control_terminal(policy, &opts) {
                Ok(started) => {
                    let client = Arc::clone(&started.client);
                    return Ok(StartedBackend {
                        reader: Box::new(started.reader),
                        writer: Box::new(started.writer),
                        backend: BackendControl::TmuxControl {
                            terminal: started.terminal,
                        },
                        waiter: Box::new(move || client.wait_done()),
                        output_chunk: started.output_chunk,
                        drain_timeout: started.drain_timeout,
                        tmux_attached: true,
                        attached_tmux_path: Some(tmux_path),
                    });
                }
                Err(TmuxControlStartError::Unsupported) => {}
                Err(TmuxControlStartError::Failed(err)) => {
                    if !cancelled.load(Ordering::Acquire) {
                        log::info!(
                            "terminal: session {} attaches to tmux through a PTY: {err}",
                            req.session_id
                        );
                    } else {
                        return Err("cancelled".to_owned());
                    }
                }
            }

            let mut pty_req =
                RunRequest::new(&tmux_path, tmux_start_args(&req.tmux_session, &start_dir));
            pty_req.env_overrides = build_term_env(tmux_env);
            if !start_dir.is_empty() {
                pty_req.current_dir = Some(PathBuf::from(&start_dir));
            }
            let pty = policy
                .start_pty(&pty_req, cols, rows)
                .map_err(|err| format!("failed to start tmux: {err}"))?;
            return wrap_pty(pty, true, Some(tmux_path));
        }
        log::info!(
            "terminal: tmux requested but not found for session {}, falling back to plain shell",
            req.session_id
        );
    }
    #[cfg(not(unix))]
    let _ = cancelled;

    let env = build_term_env(tmux_env);
    let pty = if !req.shell.is_empty() {
        let mut pty_req = RunRequest::new(&req.shell, std::iter::empty::<&str>());
        pty_req.env_overrides = env;
        if !start_dir.is_empty() {
            pty_req.current_dir = Some(PathBuf::from(&start_dir));
        }
        policy.start_pty(&pty_req, cols, rows)
    } else {
        let shell = detect_shell(policy);
        let mut pty_req = RunRequest::new(shell, std::iter::empty::<&str>());
        pty_req.env_overrides = env;
        if !start_dir.is_empty() {
            pty_req.current_dir = Some(PathBuf::from(&start_dir));
        }
        policy.start_agent_path_pty(&pty_req, cols, rows)
    }
    .map_err(|err| format!("failed to start shell: {err}"))?;

    wrap_pty(pty, false, None)
}

fn wrap_pty(
    pty: labtether_agent_security::PtySession,
    tmux_attached: bool,
    attached_tmux_path: Option<String>,
) -> Result<StartedBackend, String> {
    let parts = pty
        .into_parts()
        .ok_or_else(|| "failed to start shell: PTY handles missing".to_owned())?;
    let mut child = parts.child;
    let shell = Shell::new(child.process_id());
    let waited = shell.clone();
    Ok(StartedBackend {
        reader: parts.reader,
        writer: parts.writer,
        backend: BackendControl::Pty {
            master: parts.master,
            killer: parts.killer,
            shell,
        },
        waiter: Box::new(move || {
            let _ = child.wait();
            waited.has_ended();
        }),
        output_chunk: TERMINAL_OUTPUT_CHUNK_BYTES,
        drain_timeout: TERMINAL_OUTPUT_DRAIN_TIMEOUT,
        tmux_attached,
        attached_tmux_path,
    })
}

fn build_term_env(extra: &[(String, String)]) -> Vec<(String, String)> {
    let mut env = vec![("TERM".to_owned(), "xterm-256color".to_owned())];
    env.extend(extra.iter().cloned());
    env
}

/// Streams output chunks from `reader` to `sink` until EOF, error, or send failure.
pub fn stream_output(
    sink: &Arc<dyn ReplySink>,
    session_id: &str,
    mut reader: Box<dyn Read + Send>,
    chunk_size: usize,
) {
    let mut buf = vec![0u8; chunk_size.max(TERMINAL_OUTPUT_CHUNK_BYTES)];
    loop {
        match reader.read(&mut buf) {
            Ok(0) => return,
            Ok(n) => {
                let payload = TerminalDataPayload {
                    session_id: session_id.to_owned(),
                    data: BASE64.encode(&buf[..n]),
                };
                let Ok(msg) = Message::with_data(MSG_TERMINAL_DATA, session_id, &payload) else {
                    return;
                };
                if sink.send(&msg).is_err() {
                    return;
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(err) => {
                // Unix PTY returns EIO (5); Windows ConPTY returns ERROR_BROKEN_PIPE (109).
                if !matches!(err.raw_os_error(), Some(5 | 109)) {
                    log::debug!("terminal: read ended for session {session_id}: {err}");
                }
                return;
            }
        }
    }
}

/// Waits for process exit then waits up to `drain_timeout` for `output_done`
/// before closing orphaned streams and calling `abandoned`.
pub fn spawn_exit_watcher(
    waiter: Box<dyn FnOnce() + Send>,
    session: Arc<TerminalSession>,
    output_done: Arc<(Mutex<bool>, Condvar)>,
    drain_timeout: Duration,
    abandoned: impl FnOnce() + Send + 'static,
) {
    let _ = thread::Builder::new()
        .name("terminal-wait".to_owned())
        .spawn(move || {
            waiter();
            let (lock, cond) = &*output_done;
            let mut done = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            if !*done {
                let (next, _) = cond
                    .wait_timeout(done, drain_timeout)
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                done = next;
            }
            if !*done {
                drop(done);
                session.close();
                abandoned();
            }
        });
}

/// Resolves the best available shell on this OS that the command rules allow.
#[cfg(unix)]
pub fn detect_shell(policy: &CommandPolicy) -> String {
    if let Some((_, shell)) = policy.child_env().iter().find(|(key, _)| key == "SHELL")
        && !shell.is_empty()
        && Path::new(shell).exists()
        && policy.allows_program(shell)
    {
        return shell.clone();
    }
    for candidate in ["/bin/zsh", "/bin/bash", "/bin/sh"] {
        if Path::new(candidate).exists() && policy.allows_program(candidate) {
            return candidate.to_owned();
        }
    }
    for candidate in ["zsh", "bash", "sh"] {
        if let Ok(found) = look_path(candidate, policy.search_path()) {
            return found.to_string_lossy().into_owned();
        }
    }
    "/bin/sh".to_owned()
}

/// Resolves the best available shell on Windows (`pwsh`, `powershell`, `cmd`).
#[cfg(windows)]
pub fn detect_shell(policy: &CommandPolicy) -> String {
    for candidate in ["pwsh", "powershell"] {
        if let Ok(found) = look_path(candidate, policy.search_path()) {
            let path = found.to_string_lossy().into_owned();
            if policy.allows_program(&path) {
                return path;
            }
        }
    }
    if let Some((_, comspec)) = policy
        .child_env()
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case("COMSPEC"))
        && !comspec.is_empty()
        && Path::new(comspec).exists()
        && policy.allows_program(comspec)
    {
        return comspec.clone();
    }
    if let Ok(found) = look_path("cmd", policy.search_path()) {
        return found.to_string_lossy().into_owned();
    }
    "cmd.exe".to_owned()
}

/// Starting directory for a new terminal: current user's home directory if present.
pub fn terminal_start_dir() -> String {
    let (_, home) = current_user_account();
    match home {
        Some(dir) if dir.is_dir() => dir.to_string_lossy().into_owned(),
        _ => String::new(),
    }
}

pub fn handle_terminal_probe(policy: &CommandPolicy) -> Option<Message> {
    #[cfg(unix)]
    let tmux_path = look_path("tmux", policy.search_path())
        .ok()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default();
    #[cfg(not(unix))]
    let tmux_path = {
        let _ = policy;
        String::new()
    };
    let resp = TerminalProbeResponse {
        has_tmux: !tmux_path.is_empty(),
        tmux_path,
    };
    Message::with_data(MSG_TERMINAL_PROBED, "", &resp).ok()
}

pub fn send_terminal_started(sink: &dyn ReplySink, session_id: &str, tmux_attached: bool) {
    let data = TerminalStartedData {
        session_id: session_id.to_owned(),
        tmux_attached,
    };
    if let Ok(msg) = Message::with_data(MSG_TERMINAL_STARTED, session_id, &data) {
        let _ = sink.send(&msg);
    }
}

pub fn send_terminal_closed(sink: &dyn ReplySink, session_id: &str, reason: &str) {
    let data = TerminalCloseData {
        session_id: session_id.to_owned(),
        reason: reason.to_owned(),
    };
    if let Ok(msg) = Message::with_data(MSG_TERMINAL_CLOSED, session_id, &data) {
        let _ = sink.send(&msg);
    }
}

pub fn try_send_terminal_closed(sink: &dyn ReplySink, session_id: &str, reason: &str) {
    let data = TerminalCloseData {
        session_id: session_id.to_owned(),
        reason: reason.to_owned(),
    };
    if let Ok(msg) = Message::with_data(MSG_TERMINAL_CLOSED, session_id, &data) {
        let _ = sink.try_send(&msg);
    }
}
