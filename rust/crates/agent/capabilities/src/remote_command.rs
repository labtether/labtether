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

use labtether_agent_config::Settings;
use labtether_agent_core::{Features, RequestContext, authorize};
use labtether_agent_security::{CommandPolicy, CommandStop};
use labtether_protocol::{
    CommandRequestData, CommandResultData, MSG_COMMAND_REQUEST, MSG_COMMAND_RESULT, Message,
};

use crate::Commands;
use crate::device_command::{self, End, remote_command_timeout};

const REQUIRED_CAPABILITIES: &[&str] =
    &["agent.command.execute", "command.execute", "agent.command"];

pub fn register(features: &mut Features, _settings: &Settings, commands: &Commands) {
    let policy = Arc::clone(&commands.policy);
    features.on_message_with_context(MSG_COMMAND_REQUEST, move |message, ctx| {
        handle(message, ctx, &policy)
    });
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

    let timeout = remote_command_timeout(req.timeout);
    let ended = device_command::run(policy, &req.command, timeout, &CommandStop::default());
    let status = match ended.end {
        End::Succeeded => "succeeded",
        _ => "failed",
    };
    make_result(req, status, ended.output, ended.exit_code)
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
