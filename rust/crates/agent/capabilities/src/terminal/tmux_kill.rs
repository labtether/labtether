//! tmux detach classification and `terminal.tmux_kill` handler.
//! Active on Unix (Linux and macOS); Windows reports tmux unavailable.

use labtether_agent_security::CommandPolicy;
use labtether_protocol::Message;

#[cfg(unix)]
use labtether_agent_platform::look_path;
#[cfg(unix)]
use labtether_agent_platform::tool_output::gotext::{lossy, trim_space};
#[cfg(unix)]
use labtether_agent_security::RunRequest;
#[cfg(unix)]
use labtether_protocol::{CommandResultData, MSG_COMMAND_RESULT, TerminalTmuxKillData};
#[cfg(unix)]
use std::time::Duration;

use super::session::{TERMINAL_SHELL_EXITED_REASON, TERMINAL_TMUX_DETACHED_REASON};

#[cfg(unix)]
const TMUX_SESSION_CHECK_TIMEOUT: Duration = Duration::from_secs(3);
#[cfg(unix)]
const MAX_TMUX_KILL_OUTPUT_BYTES: usize = 64 * 1024;
#[cfg(unix)]
const DEFAULT_TMUX_KILL_TIMEOUT_SECS: i64 = 60;
#[cfg(unix)]
const MAX_TMUX_KILL_TIMEOUT_SECS: i64 = 300;

/// Distinguishes shell exit from client detach for a tmux terminal.
#[cfg(unix)]
pub fn tmux_client_close_reason(
    policy: &CommandPolicy,
    tmux_path: &str,
    session: &str,
    tmux_env: &[(String, String)],
) -> &'static str {
    let mut req = RunRequest::new(tmux_path, ["has-session", "-t", &format!("={session}")]);
    req.timeout = Some(TMUX_SESSION_CHECK_TIMEOUT);
    req.env_overrides = tmux_env.to_vec();
    if let Ok(fin) = policy.run(&req)
        && !fin.timed_out
        && fin.status.code() == Some(1)
    {
        return TERMINAL_SHELL_EXITED_REASON;
    }
    TERMINAL_TMUX_DETACHED_REASON
}

#[cfg(not(unix))]
pub fn tmux_client_close_reason(
    _policy: &CommandPolicy,
    _tmux_path: &str,
    _session: &str,
    _tmux_env: &[(String, String)],
) -> &'static str {
    let _ = TERMINAL_TMUX_DETACHED_REASON;
    TERMINAL_SHELL_EXITED_REASON
}

#[cfg(unix)]
pub fn handle_terminal_tmux_kill(
    policy: &CommandPolicy,
    tmux_env: &[(String, String)],
    message: &Message,
) -> Option<Message> {
    let req: TerminalTmuxKillData = match message.decode() {
        Ok(req) => req,
        Err(err) => {
            log::warn!("terminal: invalid tmux kill request: {err}");
            return None;
        }
    };
    let reply = |status: &str, output: String| -> Option<Message> {
        let data = CommandResultData {
            job_id: req.job_id.clone(),
            session_id: req.session_id.clone(),
            command_id: req.command_id.clone(),
            status: status.to_owned(),
            output,
            exit_code: None,
        };
        Message::with_data(MSG_COMMAND_RESULT, &req.job_id, &data).ok()
    };

    let tmux_session = req.tmux_session.trim();
    if tmux_session.is_empty() {
        return reply("failed", "tmux session name is required".to_owned());
    }
    let Ok(tmux_path_buf) = look_path("tmux", policy.search_path()) else {
        return reply("failed", "tmux not available".to_owned());
    };
    let tmux_path = tmux_path_buf.to_string_lossy().into_owned();
    let timeout_secs = if req.timeout <= 0 {
        DEFAULT_TMUX_KILL_TIMEOUT_SECS
    } else {
        req.timeout.min(MAX_TMUX_KILL_TIMEOUT_SECS)
    };
    let timeout = Duration::from_secs(timeout_secs as u64);

    let mut check_req = RunRequest::new(&tmux_path, ["has-session", "-t", tmux_session]);
    check_req.timeout = Some(timeout);
    check_req.output_limit = MAX_TMUX_KILL_OUTPUT_BYTES;
    check_req.env_overrides = tmux_env.to_vec();
    match policy.run(&check_req) {
        Ok(fin) if fin.timed_out => {
            return reply("failed", "tmux session check timed out".to_owned());
        }
        Ok(fin) if !fin.status.success() => {
            return reply("succeeded", String::new());
        }
        Ok(_) => {}
        Err(err) => return reply("failed", err.to_string()),
    }

    let mut kill_req = RunRequest::new(&tmux_path, ["kill-session", "-t", tmux_session]);
    kill_req.timeout = Some(timeout);
    kill_req.output_limit = MAX_TMUX_KILL_OUTPUT_BYTES;
    kill_req.env_overrides = tmux_env.to_vec();
    match policy.run(&kill_req) {
        Ok(fin) if fin.timed_out => reply("failed", "tmux session kill timed out".to_owned()),
        Ok(fin) if fin.status.success() => reply("succeeded", truncate_output(&fin.output)),
        Ok(fin) => {
            let trimmed = truncate_output(&fin.output);
            let msg = if trimmed.is_empty() {
                format!("exit status {}", fin.status)
            } else {
                trimmed
            };
            reply("failed", msg)
        }
        Err(err) => reply("failed", err.to_string()),
    }
}

#[cfg(not(unix))]
pub fn handle_terminal_tmux_kill(
    _policy: &CommandPolicy,
    _tmux_env: &[(String, String)],
    message: &Message,
) -> Option<Message> {
    let req: labtether_protocol::TerminalTmuxKillData = message.decode().ok()?;
    let data = labtether_protocol::CommandResultData {
        job_id: req.job_id.clone(),
        session_id: req.session_id,
        command_id: req.command_id,
        status: "failed".to_owned(),
        output: "tmux not available".to_owned(),
        exit_code: None,
    };
    Message::with_data(labtether_protocol::MSG_COMMAND_RESULT, &req.job_id, &data).ok()
}

#[cfg(unix)]
fn truncate_output(bytes: &[u8]) -> String {
    let slice = if bytes.len() > MAX_TMUX_KILL_OUTPUT_BYTES {
        &bytes[..MAX_TMUX_KILL_OUTPUT_BYTES]
    } else {
        bytes
    };
    lossy(trim_space(slice))
}
