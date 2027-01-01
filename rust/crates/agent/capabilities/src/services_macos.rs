#![cfg_attr(not(target_os = "macos"), allow(dead_code))]

//! macOS Services page backed by `launchd` (`/bin/launchctl`):
//! `service.list` and `service.action` (`start`, `stop`, `restart`, `enable`,
//! `disable`), advertising `service_backend=launchd`.
//!
//! The `launchctl list` parser compiles on every OS so CI tests it everywhere;
//! live `register` compiles on macOS only.

use labtether_agent_platform::tool_output::gotext::lossy;
use labtether_agent_platform::tool_output::services::ServiceRow;

#[cfg(target_os = "macos")]
use std::sync::Arc;
#[cfg(target_os = "macos")]
use std::time::Duration;

#[cfg(target_os = "macos")]
use labtether_agent_config::Settings;
#[cfg(target_os = "macos")]
use labtether_agent_core::Features;
#[cfg(target_os = "macos")]
use labtether_agent_platform::command_exists;
#[cfg(target_os = "macos")]
use labtether_agent_platform::process::current_euid;
#[cfg(target_os = "macos")]
use labtether_agent_platform::tool_output::gotext::trim_space;
#[cfg(target_os = "macos")]
use labtether_agent_security::{CommandPolicy, RunRequest, go_outcome};
#[cfg(target_os = "macos")]
use labtether_protocol::{
    MSG_SERVICE_ACTION, MSG_SERVICE_LIST, MSG_SERVICE_LISTED, MSG_SERVICE_RESULT,
    ServiceActionData, ServiceInfo, ServiceListData, ServiceListedData, ServiceResultData,
};

#[cfg(target_os = "macos")]
use crate::Commands;

#[cfg(target_os = "macos")]
const LIST_TIMEOUT: Duration = Duration::from_secs(15);
#[cfg(target_os = "macos")]
const ACTION_TIMEOUT: Duration = Duration::from_secs(30);

/// The status of a service that ended because it was asked to (SIGTERM).
const STOPPED: &str = "-15";

/// Parses `launchctl list` output (`PID\tStatus\tLabel`) into sorted [`ServiceRow`]s.
pub(crate) fn parse_launchctl_list(output: &[u8]) -> Vec<ServiceRow> {
    let text = lossy(output);
    let mut rows = Vec::new();
    for (index, raw_line) in text.lines().enumerate() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        let mut parts = line.splitn(3, '\t');
        let (Some(pid), Some(status), Some(label)) = (parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        let (pid, status, label) = (pid.trim(), status.trim(), label.trim());
        if index == 0 && pid.eq_ignore_ascii_case("PID") && label.eq_ignore_ascii_case("Label") {
            continue;
        }
        if label.is_empty() {
            continue;
        }
        let (active_state, sub_state) = if pid != "-" && pid.parse::<u32>().is_ok() {
            ("active", "running")
        } else if matches!(status, "0" | "-" | STOPPED) {
            ("inactive", "dead")
        } else {
            ("failed", "failed")
        };
        rows.push(ServiceRow {
            name: label.to_owned(),
            description: String::new(),
            active_state: active_state.to_owned(),
            sub_state: sub_state.to_owned(),
            enabled: String::new(),
            load_state: "loaded".to_owned(),
        });
    }
    rows.sort_by(|a, b| a.name.cmp(&b.name));
    rows
}

/// Validates a launchd service label and builds the `launchctl` argument vector.
pub(crate) fn launchctl_action_args(
    action: &str,
    label: &str,
    euid: u32,
) -> Result<Vec<String>, String> {
    if !matches!(action, "start" | "stop" | "restart" | "enable" | "disable") {
        return Err(format!(
            "invalid action {action:?}: must be start, stop, restart, enable, or disable"
        ));
    }
    let label = label.trim();
    if label.is_empty()
        || label.starts_with('-')
        || label.contains('/')
        || label.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return Err("invalid launchd service label".to_owned());
    }
    let domain = if euid == 0 {
        "system".to_owned()
    } else {
        format!("gui/{euid}")
    };
    let target = format!("{domain}/{label}");
    let args = match action {
        "start" => vec!["kickstart".to_owned(), target],
        "restart" => vec!["kickstart".to_owned(), "-k".to_owned(), target],
        "stop" => vec!["kill".to_owned(), "SIGTERM".to_owned(), target],
        "enable" => vec!["enable".to_owned(), target],
        "disable" => vec!["disable".to_owned(), target],
        _ => return Err("unsupported action".to_owned()),
    };
    Ok(args)
}

#[cfg(target_os = "macos")]
pub fn register(features: &mut Features, _settings: &Settings, commands: &Commands) {
    let policy = Arc::clone(&commands.policy);
    if !command_exists("launchctl", policy.search_path()) {
        features.advertise("service_backend", "none");
        return;
    }
    let list_policy = Arc::clone(&policy);
    features.on_request(
        MSG_SERVICE_LIST,
        MSG_SERVICE_LISTED,
        |req: &ServiceListData| &req.request_id,
        move |req| handle_list(req, &list_policy),
    );
    features.on_request(
        MSG_SERVICE_ACTION,
        MSG_SERVICE_RESULT,
        |req: &ServiceActionData| &req.request_id,
        move |req| handle_action(req, &policy),
    );
    features.advertise("service_backend", "launchd");
}

#[cfg(target_os = "macos")]
fn handle_list(req: ServiceListData, policy: &CommandPolicy) -> ServiceListedData {
    let mut cmd = RunRequest::new("launchctl", ["list"]);
    cmd.timeout = Some(LIST_TIMEOUT);
    let outcome = go_outcome(policy.run(&cmd), cmd.output_limit);
    match outcome.error {
        None => ServiceListedData {
            request_id: req.request_id,
            services: parse_launchctl_list(&outcome.output)
                .into_iter()
                .map(|row| ServiceInfo {
                    name: row.name,
                    description: row.description,
                    active_state: row.active_state,
                    sub_state: row.sub_state,
                    enabled: row.enabled,
                    load_state: row.load_state,
                })
                .collect(),
            error: String::new(),
        },
        Some(_) if outcome.timed_out => ServiceListedData {
            request_id: req.request_id,
            services: Vec::new(),
            error: "launchctl list timed out".to_owned(),
        },
        Some(err) => ServiceListedData {
            request_id: req.request_id,
            services: Vec::new(),
            error: format!("launchctl list: {err}"),
        },
    }
}

#[cfg(target_os = "macos")]
fn handle_action(req: ServiceActionData, policy: &CommandPolicy) -> ServiceResultData {
    let action = req.action.trim();
    let args = match launchctl_action_args(action, &req.service, current_euid()) {
        Ok(args) => args,
        Err(error) => {
            return ServiceResultData {
                request_id: req.request_id,
                ok: false,
                output: String::new(),
                error,
            };
        }
    };
    let mut cmd = RunRequest::new("launchctl", args);
    cmd.timeout = Some(ACTION_TIMEOUT);
    let outcome = go_outcome(policy.run(&cmd), cmd.output_limit);
    let output = lossy(trim_space(&outcome.output));
    match outcome.error {
        None => ServiceResultData {
            request_id: req.request_id,
            ok: true,
            output,
            error: String::new(),
        },
        Some(_) if outcome.timed_out => ServiceResultData {
            request_id: req.request_id,
            ok: false,
            output,
            error: "launchctl timed out".to_owned(),
        },
        Some(error) => ServiceResultData {
            request_id: req.request_id,
            ok: false,
            output,
            error,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Risk: `launchctl list` header, running PIDs, clean exits, and non-zero
    /// failure statuses could be misclassified in the macOS Services page.
    #[test]
    fn parses_launchctl_list_states_and_builds_domain_args() {
        let sample = concat!(
            "PID\tStatus\tLabel\n",
            "412\t0\tcom.labtether.agent\n",
            "-\t0\tcom.apple.mdworker.shared\n",
            "-\t78\tcom.example.broken\n",
            "-\t-15\tcom.example.stopped\n",
        );
        let rows = parse_launchctl_list(sample.as_bytes());
        assert_eq!(rows.len(), 4);
        assert_eq!(rows[0].name, "com.apple.mdworker.shared");
        assert_eq!(
            (rows[0].active_state.as_str(), rows[0].sub_state.as_str()),
            ("inactive", "dead")
        );
        assert_eq!(rows[1].name, "com.example.broken");
        assert_eq!(
            (rows[1].active_state.as_str(), rows[1].sub_state.as_str()),
            ("failed", "failed")
        );
        // Stopped by a person, which is no failure.
        assert_eq!(rows[2].name, "com.example.stopped");
        assert_eq!(rows[2].active_state, "inactive");
        assert_eq!(rows[3].name, "com.labtether.agent");
        assert_eq!(
            (rows[3].active_state.as_str(), rows[3].sub_state.as_str()),
            ("active", "running")
        );

        assert_eq!(
            launchctl_action_args("restart", "com.labtether.agent", 0).unwrap(),
            ["kickstart", "-k", "system/com.labtether.agent"]
        );
        assert_eq!(
            launchctl_action_args("stop", "com.labtether.agent", 501).unwrap(),
            ["kill", "SIGTERM", "gui/501/com.labtether.agent"]
        );
        assert!(launchctl_action_args("restart", "-bad", 0).is_err());
        assert!(launchctl_action_args("restart", "a/b", 0).is_err());
    }
}
