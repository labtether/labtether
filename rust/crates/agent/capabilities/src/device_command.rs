//! Commands that people write in actions, schedules and the API, run under the rules in the
//! settings of this device. The same path as the 2.0 agent: no shell, the blocked words, the
//! allowed commands, the files that stay private, the clean environment, 30 seconds unless the
//! Hub asks for another time (at most 5 minutes) and 64 KiB of output.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use labtether_agent_core::ws_transport::AgentCommandReply;
use labtether_agent_platform::tool_output::gotext::{lossy, trim_space};
use labtether_agent_security::{
    Capture, CommandPolicy, CommandStop, DEFAULT_WAIT_DELAY, Refusal, RunError, exit_error,
    normalize_executable_name, sanitize_log_value,
};

use crate::Commands;

mod refusal;

pub(crate) const DEFAULT_COMMAND_TIMEOUT: Duration = Duration::from_secs(30);
pub(crate) const MAX_REMOTE_COMMAND_TIMEOUT: Duration = Duration::from_secs(5 * 60);
pub(crate) const MAX_COMMAND_OUTPUT_BYTES: usize = 64 * 1024;
const MAX_LOGGED: usize = 64;
/// Written commands that run at the same time. More are refused, so that there is always room
/// for the lists and buttons of the device page.
const MAX_RUNNING: usize = 4;
/// What a shell answers for a command that it may not start.
const NOT_ALLOWED: i64 = 126;
/// What a shell answers when there is no such program.
const NOT_FOUND: i64 = 127;
const STOPPED_NOTE: &str = "command stopped with the agent";
const TRUNCATED_NOTE: &str = "\n...output truncated";
const HELD_OUTPUT_NOTE: &str =
    "command output did not close after process exit; descendant processes may still be running";

pub(crate) fn remote_command_timeout(seconds: i64) -> Duration {
    match u64::try_from(seconds) {
        Ok(0) | Err(_) => DEFAULT_COMMAND_TIMEOUT,
        Ok(seconds) => Duration::from_secs(seconds).min(MAX_REMOTE_COMMAND_TIMEOUT),
    }
}

/// How a command ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum End {
    Succeeded,
    Failed,
    TimedOut,
    Stopped,
    /// Nothing was started.
    Refused(Refusal),
    /// The program is allowed and is not on this device.
    NotFound(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Ended {
    pub end: End,
    /// What the command printed, and a last line from the agent when there is no exit code.
    pub output: String,
    /// `None` for a command that did not start, or that was stopped.
    pub exit_code: Option<i64>,
}

impl Ended {
    fn new(end: End, output: String, exit_code: Option<i64>) -> Self {
        Self {
            end,
            output,
            exit_code,
        }
    }

    fn refused(refusal: Refusal) -> Self {
        log::warn!("agentws: command blocked by runtime policy: {refusal}");
        let output = refusal.to_string();
        Self::new(End::Refused(refusal), output, None)
    }
}

/// Checks `command` against the rules of this device, runs it and waits for its end.
pub(crate) fn run(
    policy: &CommandPolicy,
    command: &str,
    timeout: Duration,
    stop: &CommandStop,
) -> Ended {
    let mut request = match policy.command_line_request(command) {
        Ok(request) => request,
        Err(refusal) => return Ended::refused(refusal),
    };
    request.capture = Capture::Combined;
    request.output_limit = MAX_COMMAND_OUTPUT_BYTES;
    request.timeout = Some(timeout);
    request.wait_delay = Some(DEFAULT_WAIT_DELAY);

    if stop.is_stopped() {
        return Ended::new(End::Stopped, STOPPED_NOTE.to_owned(), None);
    }
    let finished = match policy.run_until(&request, stop) {
        Ok(finished) => finished,
        Err(RunError::Refused(refusal)) => return Ended::refused(refusal),
        Err(error) => {
            let output = format!("command could not start: {error}");
            let end = match error {
                RunError::NotFound(program) => End::NotFound(program),
                _ => End::Failed,
            };
            return Ended::new(end, output, None);
        }
    };
    let mut output = lossy(trim_space(&finished.output));
    if finished.truncated {
        output.push_str(TRUNCATED_NOTE);
    }
    let noted = |end, note: &str| Ended::new(end, with_agent_note(&output, note), None);
    if finished.timed_out {
        return noted(End::TimedOut, "command timed out");
    }
    let by_signal = finished.signal().is_some();
    if finished.stopped || (by_signal && stops_now(stop)) {
        return noted(End::Stopped, STOPPED_NOTE);
    }
    if by_signal {
        let signal = exit_error(finished.status).0;
        let signal = signal.unwrap_or_else(|| "signal".to_owned());
        return noted(End::Failed, &format!("command stopped by {signal}"));
    }
    match finished.status.code() {
        Some(0) if finished.output_held => {
            let output = with_agent_note(&output, HELD_OUTPUT_NOTE);
            Ended::new(End::Failed, output, Some(0))
        }
        Some(0) => Ended::new(End::Succeeded, output, Some(0)),
        Some(code) => Ended::new(End::Failed, output, Some(i64::from(code))),
        None => noted(End::Failed, "command exit status unknown"),
    }
}

/// A service manager ends the commands of the agent in the same moment as the agent, so the
/// signal can be seen a little before the stop.
fn stops_now(stop: &CommandStop) -> bool {
    let until = Instant::now() + Duration::from_millis(300);
    while !stop.is_stopped() && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(10));
    }
    stop.is_stopped()
}

fn with_agent_note(output: &str, note: &str) -> String {
    if output.is_empty() {
        note.to_owned()
    } else {
        format!("{output}\nerror: {note}")
    }
}

/// Runs what a v3 Hub sends, when the settings of this device allow it.
#[derive(Debug, Clone)]
pub struct DeviceCommands {
    policy: Arc<CommandPolicy>,
    /// Named in a refusal, because that is where a command is allowed.
    settings_file: String,
    running: Arc<AtomicUsize>,
}

impl DeviceCommands {
    pub fn new(commands: &Commands, settings_file: String) -> Self {
        Self {
            policy: Arc::clone(&commands.policy),
            settings_file,
            running: Arc::default(),
        }
    }

    /// Blocks until the command has ended. `seconds` of 0 means the usual 30.
    pub fn run(&self, command: &str, seconds: i64, stop: &CommandStop) -> AgentCommandReply {
        let Some(_running) = Running::begin(&self.running) else {
            return reply("error", "The device is busy with other commands.", None);
        };
        // Its arguments can hold passwords.
        let program = command.split_whitespace().next().unwrap_or_default();
        let program = sanitize_log_value(&normalize_executable_name(program), MAX_LOGGED);
        let ended = run(&self.policy, command, remote_command_timeout(seconds), stop);
        log::info!("command {program} from the Hub: {}", word(&ended.end));
        let output = match &ended.end {
            End::Refused(refusal) => {
                let why = refusal::explain(refusal, command, &self.policy, &self.settings_file);
                return reply("rejected", &why, Some(NOT_ALLOWED));
            }
            End::NotFound(program) => {
                let what = format!("{program} was not found on this device.");
                return reply("failed", &what, Some(NOT_FOUND));
            }
            _ => ended.output,
        };
        reply(word(&ended.end), &output, ended.exit_code)
    }
}

/// The word for the Hub, which takes only `ok` for done.
fn word(end: &End) -> &'static str {
    match end {
        End::Succeeded => "ok",
        End::Failed | End::NotFound(_) => "failed",
        End::TimedOut => "timed_out",
        End::Stopped => "stopped",
        End::Refused(_) => "rejected",
    }
}

fn reply(status: &str, output: &str, exit_code: Option<i64>) -> AgentCommandReply {
    AgentCommandReply {
        status: status.to_owned(),
        output: output.to_owned(),
        exit_code,
    }
}

struct Running(Arc<AtomicUsize>);

impl Running {
    fn begin(count: &Arc<AtomicUsize>) -> Option<Self> {
        let more = |now: usize| (now < MAX_RUNNING).then_some(now + 1);
        count
            .try_update(Ordering::Relaxed, Ordering::Relaxed, more)
            .ok()?;
        Some(Self(Arc::clone(count)))
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

#[cfg(all(test, unix))]
mod tests;
