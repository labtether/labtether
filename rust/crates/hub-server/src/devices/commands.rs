//! Commands that people write in actions and schedules. The settings of each device decide
//! whether one runs there, and its answer has the exit code and what the command printed.

use std::time::Duration;

use super::{DeviceError, Devices, REPLY_OK, REPLY_REJECTED, last_line};
use crate::ws_broker::CommandReply;

/// How long a written command may take, as in LabTether 2.0.
const LIMIT: Duration = Duration::from_secs(30);
/// How much longer the Hub waits than the device, so that the device can tell how it ended.
pub(crate) const ANSWER_MARGIN: Duration = Duration::from_secs(3);
/// The requests that the agent answers itself.
const OWN_REQUESTS: &str = "sysop.";
const MAX_LINE_CHARS: usize = 300;
/// A refusal names the settings that allow the command.
const MAX_REFUSAL_CHARS: usize = 600;
/// Ends output that was longer than the device sends.
const CUT: &str = "...output truncated";

/// How a step of an action or a schedule ended on one device.
#[derive(Debug)]
pub(crate) struct Ran {
    pub output: String,
    pub exit_code: Option<i64>,
    pub failure: Option<Failure>,
}

#[derive(Debug)]
pub(crate) struct Failure {
    pub error: DeviceError,
    /// The same without what the command printed, for the audit log. Output can hold secrets.
    pub brief: String,
}

impl From<DeviceError> for Failure {
    fn from(error: DeviceError) -> Self {
        let brief = error.to_string();
        Self { error, brief }
    }
}

impl Failure {
    fn new(brief: String, line: &str) -> Self {
        let text = if line.is_empty() {
            format!("{brief}.")
        } else {
            format!("{brief}: {line}.")
        };
        Self {
            error: DeviceError::Failed(text),
            brief: format!("{brief}."),
        }
    }
}

impl Devices {
    /// Runs the command of the step `name` on a device.
    pub(crate) async fn run_step(&self, target: &str, name: &str, command: &str) -> Ran {
        let answer = if command.trim_start().starts_with(OWN_REQUESTS) {
            let doing = format!("run {name}");
            self.run(target, &doing, command).await
        } else {
            match self.send(target, command, LIMIT, ANSWER_MARGIN).await {
                Ok((device, reply)) => return ran(&device, reply),
                Err(error) => Err(error),
            }
        };
        match answer {
            Ok(reply) => Ran {
                output: reply.output,
                exit_code: reply.exit_code.or(Some(0)),
                failure: None,
            },
            Err(error) => Ran {
                output: String::new(),
                exit_code: None,
                failure: Some(error.into()),
            },
        }
    }
}

/// Reads the answer of `device` to a written command.
fn ran(device: &str, reply: CommandReply) -> Ran {
    let CommandReply {
        status,
        output,
        exit_code,
    } = reply;
    let line = last_line(output.trim_end().trim_end_matches(CUT), MAX_LINE_CHARS);
    let failure = match status.as_str() {
        REPLY_OK => None,
        REPLY_REJECTED => {
            let why = output.chars().filter(|c| !c.is_control());
            let why: String = why.take(MAX_REFUSAL_CHARS).collect();
            return Ran {
                output: String::new(),
                exit_code: None,
                failure: Some(Failure {
                    error: DeviceError::NotAllowed(device.to_owned(), why),
                    brief: DeviceError::Refused(device.to_owned()).to_string(),
                }),
            };
        }
        "timed_out" => {
            let seconds = LIMIT.as_secs();
            Some(Failure::new(
                format!("Stopped on {device} after {seconds} seconds"),
                "",
            ))
        }
        "stopped" => Some(Failure::new(
            format!("Stopped on {device}, because its agent stopped"),
            "",
        )),
        _ => Some(match exit_code.filter(|code| *code != 0) {
            Some(code) => Failure::new(format!("Exit code {code} on {device}"), &line),
            None => Failure::new(format!("Failed on {device}"), &line),
        }),
    };
    Ran {
        output,
        exit_code,
        failure,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn answer(status: &str, output: &str, exit_code: Option<i64>) -> (String, String) {
        let reply = CommandReply {
            status: status.to_owned(),
            output: output.to_owned(),
            exit_code,
        };
        let failure = ran("web01", reply).failure.unwrap();
        (failure.error.to_string(), failure.brief)
    }

    /// Risk: a failed command looks like a refused one, or what it printed, such as a
    /// password, is kept in the audit log.
    #[test]
    fn each_end_has_its_own_words_and_the_audit_log_gets_no_output() {
        let (error, brief) = answer("failed", "one\nkey=abc\n...output truncated", Some(2));
        assert_eq!(error, "Exit code 2 on web01: key=abc.");
        assert_eq!(brief, "Exit code 2 on web01.");

        let (error, brief) = answer("timed_out", "key=abc\nerror: command timed out", None);
        assert_eq!(error, "Stopped on web01 after 30 seconds.");
        assert_eq!(brief, error);

        let (error, brief) = answer("rejected", "Add zpool to the list.", Some(126));
        assert_eq!(
            error,
            "web01 does not allow this command. Add zpool to the list."
        );
        assert_eq!(brief, "web01 does not allow this command.");

        let (error, _) = answer("error", "The device is busy with other commands.", None);
        assert_eq!(
            error,
            "Failed on web01: The device is busy with other commands."
        );
        let (error, _) = answer("stopped", "", None);
        assert_eq!(error, "Stopped on web01, because its agent stopped.");
    }
}
