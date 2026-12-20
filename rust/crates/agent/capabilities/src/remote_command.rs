//! Remote command execution: `command.request`, ported from Go's
//! `HandleCommandRequest` (`internal/agentcore/remoteaccess/exec_ws.go`) and
//! `runRemoteCommandOutput` / `remoteCommandOutcome` (`exec_capture.go`).
//!
//! Validates the agent token (opaque tokens pass; JWT tokens must carry
//! `agent.command.execute`, `command.execute`, or `agent.command`), checks the
//! command line against `CommandPolicy` (no shell, blocked substrings/tokens,
//! prefix allowlist, read-only rules, protected secret paths), runs with a
//! bounded timeout (default 30 s, max 5 min), 64 KiB output cap, and 1 s pipe
//! drain timeout, and returns `command.result` with real exit codes when the
//! process exited normally. Advertised as `cap_commands=run` on Linux.

use std::sync::Arc;
use std::time::Duration;

use labtether_agent_config::Settings;
use labtether_agent_core::{Features, RequestContext, authorize};
use labtether_agent_platform::tool_output::gotext::{lossy, trim_space};
use labtether_agent_security::{Capture, CommandPolicy, DEFAULT_WAIT_DELAY, RunError, exit_error};
use labtether_protocol::{
    CommandRequestData, CommandResultData, MSG_COMMAND_REQUEST, MSG_COMMAND_RESULT, Message,
};

use crate::Commands;

pub(crate) const DEFAULT_COMMAND_TIMEOUT: Duration = Duration::from_secs(30);
pub(crate) const MAX_REMOTE_COMMAND_TIMEOUT: Duration = Duration::from_secs(5 * 60);
pub(crate) const MAX_COMMAND_OUTPUT_BYTES: usize = 64 * 1024;

const REQUIRED_CAPABILITIES: &[&str] =
    &["agent.command.execute", "command.execute", "agent.command"];

const HELD_OUTPUT_NOTE: &str =
    "command output did not close after process exit; descendant processes may still be running";

pub fn register(features: &mut Features, _settings: &Settings, commands: &Commands) {
    let policy = Arc::clone(&commands.policy);
    features.on_message_with_context(MSG_COMMAND_REQUEST, move |message, ctx| {
        handle(message, ctx, &policy)
    });
}

pub(crate) fn remote_command_timeout(seconds: i64) -> Duration {
    if seconds <= 0 {
        return DEFAULT_COMMAND_TIMEOUT;
    }
    let max_secs = MAX_REMOTE_COMMAND_TIMEOUT.as_secs() as i64;
    if seconds > max_secs {
        return MAX_REMOTE_COMMAND_TIMEOUT;
    }
    Duration::from_secs(seconds as u64)
}

pub(crate) fn handle(
    message: &Message,
    ctx: &RequestContext,
    policy: &CommandPolicy,
) -> Option<Message> {
    let req: CommandRequestData = match message.decode() {
        Ok(req) => req,
        Err(err) => {
            log::warn!("agentws: invalid command request: {err}");
            return None;
        }
    };
    let result = execute(&req, ctx, policy);
    match Message::with_data(MSG_COMMAND_RESULT, &req.job_id, &result) {
        Ok(reply) => Some(reply),
        Err(err) => {
            log::warn!("agentws: failed to marshal command result: {err}");
            None
        }
    }
}

pub(crate) fn execute(
    req: &CommandRequestData,
    ctx: &RequestContext,
    policy: &CommandPolicy,
) -> CommandResultData {
    let token = ctx
        .token
        .as_ref()
        .map(|secret| secret.expose().trim())
        .filter(|value| !value.is_empty());
    if token.is_none() {
        return make_result(
            req,
            "failed",
            "remote command execution requires an authenticated agent token".to_owned(),
            None,
        );
    }
    if !authorize::allows(token, REQUIRED_CAPABILITIES) {
        return make_result(
            req,
            "failed",
            "token does not include command execution capability".to_owned(),
            None,
        );
    }

    let mut run_req = match policy.command_line_request(&req.command) {
        Ok(run_req) => run_req,
        Err(refusal) => {
            log::warn!("agentws: command blocked by runtime policy: {refusal}");
            return make_result(req, "failed", refusal.to_string(), None);
        }
    };
    run_req.capture = Capture::Combined;
    run_req.output_limit = MAX_COMMAND_OUTPUT_BYTES;
    run_req.timeout = Some(remote_command_timeout(req.timeout));
    run_req.wait_delay = Some(DEFAULT_WAIT_DELAY);

    match policy.run(&run_req) {
        Err(RunError::Refused(refusal)) => {
            log::warn!("agentws: command blocked by runtime policy: {refusal}");
            make_result(req, "failed", refusal.to_string(), None)
        }
        Err(error) => make_result(
            req,
            "failed",
            format!("command could not start: {error}"),
            None,
        ),
        Ok(finished) => {
            let mut output = lossy(trim_space(&finished.output));
            if finished.truncated {
                output.push_str("\n...output truncated");
            }
            if finished.timed_out {
                return make_result(
                    req,
                    "failed",
                    with_agent_note(&output, "command timed out"),
                    None,
                );
            }
            if finished.signal().is_some() {
                let sig = exit_error(finished.status)
                    .0
                    .unwrap_or_else(|| "signal".to_owned());
                return make_result(
                    req,
                    "failed",
                    with_agent_note(&output, &format!("command stopped by {sig}")),
                    None,
                );
            }
            match finished.status.code() {
                Some(0) if finished.output_held => make_result(
                    req,
                    "failed",
                    with_agent_note(&output, HELD_OUTPUT_NOTE),
                    Some(0),
                ),
                Some(0) => make_result(req, "succeeded", output, Some(0)),
                Some(code) => make_result(req, "failed", output, Some(i64::from(code))),
                None => make_result(
                    req,
                    "failed",
                    with_agent_note(&output, "command exit status unknown"),
                    None,
                ),
            }
        }
    }
}

fn make_result(
    req: &CommandRequestData,
    status: &str,
    output: String,
    exit_code: Option<i64>,
) -> CommandResultData {
    CommandResultData {
        job_id: req.job_id.clone(),
        session_id: req.session_id.clone(),
        command_id: req.command_id.clone(),
        status: status.to_owned(),
        output,
        exit_code,
    }
}

fn with_agent_note(output: &str, note: &str) -> String {
    if output.is_empty() {
        note.to_owned()
    } else {
        format!("{output}\nerror: {note}")
    }
}
