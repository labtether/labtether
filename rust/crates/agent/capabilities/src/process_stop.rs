//! Stops one process for a v3 Hub. The request names the process as well as its ID, and the
//! answer is good only when the process has ended.

use std::io::ErrorKind;
use std::time::Duration;

use labtether_agent_config::Settings;
use labtether_agent_core::Features;
use labtether_agent_platform::process_handle::ProcessHandle;
use labtether_agent_platform::processes::process_name;
use labtether_agent_platform::procps::TextMode;
use labtether_protocol::{MSG_PROCESS_KILL, MSG_PROCESS_KILL_RESULT, Message};
use serde::Deserialize;
use serde_json::json;

use crate::Commands;

fn text_mode(settings: &Settings) -> TextMode {
    if settings.utf8_locale {
        TextMode::Utf8
    } else {
        TextMode::Plain
    }
}

fn names_match(actual: &str, expected: &str) -> bool {
    if cfg!(windows) {
        actual.eq_ignore_ascii_case(expected)
    } else {
        actual == expected
    }
}

/// How long a process gets to end. Shorter than the Hub waits for the answer.
const END_WITHIN: Duration = Duration::from_secs(8);

#[derive(Debug, Deserialize)]
pub(crate) struct StopRequest {
    pub pid: i64,
    /// The name the process list showed for `pid`.
    pub name: String,
    #[serde(default)]
    pub force: bool,
}

/// Not registered where the device's command rules forbid it.
pub fn register(features: &mut Features, settings: &Settings, commands: &Commands) {
    if !commands.policy.may_stop_processes() {
        return;
    }
    let mode = text_mode(settings);
    features.on_message(MSG_PROCESS_KILL, move |message| {
        let result = message
            .decode::<StopRequest>()
            .map_err(|_| "The request was not readable".to_owned())
            .and_then(|request| stop(&request, mode, END_WITHIN));
        if let Err(reason) = &result {
            log::warn!("process not stopped: {reason}");
        }
        let answer = json!({ "ok": result.is_ok(), "error": result.err().unwrap_or_default() });
        Message::with_data(MSG_PROCESS_KILL_RESULT, &message.id, &answer).ok()
    });
}

/// The error is the reason for a person, without a full stop.
pub(crate) fn stop(request: &StopRequest, mode: TextMode, within: Duration) -> Result<(), String> {
    let StopRequest { pid, name, force } = request;
    if *pid <= 1 {
        return Err("The first process of a system cannot be stopped".to_owned());
    }
    if *pid == i64::from(std::process::id()) {
        return Err("It is the LabTether agent".to_owned());
    }
    let ended = || "It has already ended".to_owned();
    let process = match ProcessHandle::open(*pid) {
        Ok(process) => process,
        Err(error) if error.kind() == ErrorKind::NotFound => return Err(ended()),
        Err(error) => return Err(error.to_string()),
    };
    // Read after the handle is open, so the name belongs to the process the handle holds.
    match process_name(*pid, mode) {
        None => return Err(ended()),
        Some(now) if !names_match(&now, name) => return Err(format!("Process {pid} is {now} now")),
        Some(_) => {}
    }
    match process.signal(*force) {
        Ok(()) => {}
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
        Err(error) if error.kind() == ErrorKind::PermissionDenied => {
            return Err("The agent does not have the right to stop it".to_owned());
        }
        Err(error) => return Err(error.to_string()),
    }
    match process.has_ended_within(within) {
        Ok(true) => Ok(()),
        Ok(false) => Err(format!("It still runs after {} seconds", within.as_secs())),
        Err(error) => Err(error.to_string()),
    }
}
