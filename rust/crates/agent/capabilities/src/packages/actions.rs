//! Package management actions: `package.action`, ported from Go's
//! `HandlePackageAction` (`internal/agentcore/backends/package_handler.go`)
//! and `LinuxPackageBackend.PerformAction` (`package_backend_linuxpm.go`).

use std::path::Path;
use std::time::{Duration, Instant};

use labtether_agent_platform::command_exists;
use labtether_agent_platform::tool_output::gotext::{lossy, trim_space};
use labtether_agent_security::{CommandPolicy, RunRequest, go_outcome};
use labtether_protocol::{MSG_PACKAGE_RESULT, Message, PackageResultData};
use serde_json::Value;

use super::lists::detect_manager;
use super::policy::normalize_and_validate;
use super::{is_root, request};

/// Go's `MaxCommandOutputBytes`: 64 KiB of combined action output retained.
pub(crate) const MAX_COMMAND_OUTPUT_BYTES: usize = 64 * 1024;

/// Go's `PackageActionCommandTimeout`: shared across all commands in one action.
pub(crate) const ACTION_TIMEOUT: Duration = Duration::from_secs(10 * 60);

const MAX_REQUEST_ID_BYTES: usize = 512;

/// A single package manager command to run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ActionCommand {
    pub program: String,
    pub args: Vec<String>,
}

/// Outcome of a Linux package action.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct ActionOutcome {
    pub output: String,
    pub reboot_required: bool,
}

/// Go's `TruncateCommandOutput`: trims combined output, cutting to `max_bytes`
/// with a `\n...output truncated` suffix when larger.
pub(crate) fn truncate_command_output(payload: &[u8], max_bytes: usize) -> String {
    let limit = if max_bytes == 0 { 8 * 1024 } else { max_bytes };
    if payload.len() <= limit {
        return lossy(trim_space(payload));
    }
    format!(
        "{}\n...output truncated",
        lossy(trim_space(&payload[..limit]))
    )
}

/// Validates package tokens and builds the ordered command list (prepending
/// `apt-get update` for `apt-get` install/upgrade, and one invocation per
/// package for `winget` targeted actions).
pub(crate) fn build_action_commands(
    manager: &str,
    action: &str,
    packages: &[String],
) -> Result<Vec<ActionCommand>, String> {
    if manager == "winget" {
        return build_winget_commands(action, packages);
    }
    let args = build_action_args(manager, action, packages)?;
    let mut commands = Vec::with_capacity(2);
    if manager == "apt-get" && (action == "install" || action == "upgrade") {
        commands.push(ActionCommand {
            program: manager.to_owned(),
            args: vec!["update".to_owned()],
        });
    }
    commands.push(ActionCommand {
        program: manager.to_owned(),
        args,
    });
    Ok(commands)
}

fn build_winget_commands(action: &str, packages: &[String]) -> Result<Vec<ActionCommand>, String> {
    let packages = normalize_and_validate(packages)?;
    if action == "upgrade" && packages.is_empty() {
        return Ok(vec![ActionCommand {
            program: "winget".to_owned(),
            args: [
                "upgrade",
                "--all",
                "--silent",
                "--accept-package-agreements",
                "--accept-source-agreements",
                "--disable-interactivity",
            ]
            .into_iter()
            .map(str::to_owned)
            .collect(),
        }]);
    }
    let mut commands = Vec::with_capacity(packages.len());
    for pkg in packages {
        let args: Vec<String> = match action {
            "install" => vec![
                "install",
                "--exact",
                "--id",
                &pkg,
                "--silent",
                "--accept-package-agreements",
                "--accept-source-agreements",
                "--disable-interactivity",
            ],
            "remove" => vec![
                "uninstall",
                "--exact",
                "--id",
                &pkg,
                "--silent",
                "--disable-interactivity",
            ],
            "upgrade" => vec![
                "upgrade",
                "--exact",
                "--id",
                &pkg,
                "--silent",
                "--accept-package-agreements",
                "--accept-source-agreements",
                "--disable-interactivity",
            ],
            _ => return Err("unsupported package action for winget".to_owned()),
        }
        .into_iter()
        .map(str::to_owned)
        .collect();
        commands.push(ActionCommand {
            program: "winget".to_owned(),
            args,
        });
    }
    Ok(commands)
}

fn build_action_args(
    manager: &str,
    action: &str,
    packages: &[String],
) -> Result<Vec<String>, String> {
    let packages = normalize_and_validate(packages)?;
    let with_pkgs = |prefix: &[&str]| -> Vec<String> {
        prefix
            .iter()
            .map(|s| (*s).to_owned())
            .chain(packages.iter().cloned())
            .collect()
    };
    let args = match (manager, action) {
        ("apt-get", "install") => with_pkgs(&["-y", "install", "--"]),
        ("apt-get", "remove") => with_pkgs(&["-y", "remove", "--"]),
        ("apt-get", "upgrade") if !packages.is_empty() => {
            with_pkgs(&["-y", "install", "--only-upgrade", "--"])
        }
        ("apt-get", "upgrade") => with_pkgs(&["-y", "upgrade"]),

        ("dnf" | "yum", "install") => with_pkgs(&["-y", "install"]),
        ("dnf" | "yum", "remove") => with_pkgs(&["-y", "remove"]),
        ("dnf" | "yum", "upgrade") => with_pkgs(&["-y", "upgrade"]),

        ("zypper", "install") => with_pkgs(&["--non-interactive", "install"]),
        ("zypper", "remove") => with_pkgs(&["--non-interactive", "remove"]),
        ("zypper", "upgrade") => with_pkgs(&["--non-interactive", "update"]),

        ("pacman", "install") => with_pkgs(&["--noconfirm", "-S", "--"]),
        ("pacman", "remove") => with_pkgs(&["--noconfirm", "-R", "--"]),
        ("pacman", "upgrade") if !packages.is_empty() => with_pkgs(&["--noconfirm", "-S", "--"]),
        ("pacman", "upgrade") => with_pkgs(&["--noconfirm", "-Syu"]),

        ("apk", "install") => with_pkgs(&["add"]),
        ("apk", "remove") => with_pkgs(&["del"]),
        ("apk", "upgrade") if !packages.is_empty() => with_pkgs(&["add", "--upgrade"]),
        ("apk", "upgrade") => with_pkgs(&["upgrade"]),

        ("brew", "install") => with_pkgs(&["install", "--"]),
        ("brew", "remove") => with_pkgs(&["uninstall", "--"]),
        ("brew", "upgrade") if !packages.is_empty() => with_pkgs(&["upgrade", "--"]),
        ("brew", "upgrade") => vec!["upgrade".to_owned()],

        ("choco", "install") => with_pkgs(&["install", "-y", "--no-progress"]),
        ("choco", "remove") => with_pkgs(&["uninstall", "-y", "--no-progress"]),
        ("choco", "upgrade") if !packages.is_empty() => {
            with_pkgs(&["upgrade", "-y", "--no-progress"])
        }
        ("choco", "upgrade") => ["upgrade", "all", "-y", "--no-progress"]
            .into_iter()
            .map(str::to_owned)
            .collect(),

        _ => return Err(format!("unsupported package action for {manager}")),
    };
    Ok(args)
}

/// Go's `DetectLinuxRebootRequired`: checks `/run/reboot-required`,
/// `/var/run/reboot-required`, then `needs-restarting -r` (exit code 1).
pub(crate) fn detect_reboot_required(policy: &CommandPolicy) -> bool {
    detect_reboot_required_with(
        policy,
        &[
            Path::new("/run/reboot-required"),
            Path::new("/var/run/reboot-required"),
        ],
    )
}

pub(crate) fn detect_reboot_required_with(policy: &CommandPolicy, markers: &[&Path]) -> bool {
    if markers.iter().any(|path| std::fs::metadata(path).is_ok()) {
        return true;
    }
    if command_exists("needs-restarting", policy.search_path()) {
        let req = RunRequest::new("needs-restarting", ["-r"]);
        if let Ok(finished) = policy.run(&req)
            && finished.status.code() == Some(1)
        {
            return true;
        }
    }
    false
}

/// Executes a validated package action against the host's detected manager.
pub(crate) fn perform_action<F>(
    policy: &CommandPolicy,
    action: &str,
    packages: &[String],
    timeout: Duration,
    reboot_required: F,
) -> Result<ActionOutcome, (ActionOutcome, String)>
where
    F: Fn(&CommandPolicy) -> bool,
{
    let manager = detect_manager(policy.search_path()).ok_or_else(|| {
        (
            ActionOutcome::default(),
            "no supported package manager found".to_owned(),
        )
    })?;
    let commands = build_action_commands(manager, action, packages)
        .map_err(|error| (ActionOutcome::default(), error))?;

    let deadline = Instant::now() + timeout;
    let retain_limit = MAX_COMMAND_OUTPUT_BYTES + 1;
    let mut combined: Vec<u8> = Vec::new();

    for cmd in commands {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            let result = ActionOutcome {
                output: truncate_command_output(&combined, MAX_COMMAND_OUTPUT_BYTES),
                reboot_required: reboot_required(policy),
            };
            return Err((result, "package action timed out".to_owned()));
        }

        let mut req = request(&cmd.program, cmd.args, is_root());
        req.timeout = Some(left);
        let outcome = go_outcome(policy.run(&req), req.output_limit);
        append_capped(&mut combined, &outcome.output, retain_limit);

        if let Some(error) = outcome.error {
            let result = ActionOutcome {
                output: truncate_command_output(&combined, MAX_COMMAND_OUTPUT_BYTES),
                reboot_required: reboot_required(policy),
            };
            let message = if outcome.timed_out {
                "package action timed out".to_owned()
            } else {
                error
            };
            return Err((result, message));
        }
    }

    Ok(ActionOutcome {
        output: truncate_command_output(&combined, MAX_COMMAND_OUTPUT_BYTES),
        reboot_required: reboot_required(policy),
    })
}

fn append_capped(combined: &mut Vec<u8>, chunk: &[u8], limit: usize) {
    if !combined.is_empty() && !chunk.is_empty() && combined.len() < limit {
        combined.push(b'\n');
    }
    let remaining = limit.saturating_sub(combined.len());
    let take = remaining.min(chunk.len());
    combined.extend_from_slice(&chunk[..take]);
}

/// Decodes `PackageActionData` with Go's `json.Unmarshal` semantics: `null`
/// decodes to empty defaults, while wrong field types fail.
fn decode_action(message: &Message) -> Result<(String, String, Vec<String>), String> {
    let raw = message.data.as_deref().ok_or("no payload")?;
    let value: Value = serde_json::from_str(raw.get()).map_err(|e| e.to_string())?;
    let string_field = |map: &serde_json::Map<String, Value>, key: &str| match map.get(key) {
        None | Some(Value::Null) => Ok(String::new()),
        Some(Value::String(text)) => Ok(text.clone()),
        Some(other) => Err(format!("{key} is {other}, not a string")),
    };
    let list_field = |map: &serde_json::Map<String, Value>, key: &str| match map.get(key) {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Array(items)) => items
            .iter()
            .map(|item| match item {
                Value::String(s) => Ok(s.clone()),
                Value::Null => Ok(String::new()),
                other => Err(format!("{key} element is {other}, not a string")),
            })
            .collect(),
        Some(other) => Err(format!("{key} is {other}, not an array")),
    };
    match value {
        Value::Null => Ok((String::new(), String::new(), Vec::new())),
        Value::Object(map) => Ok((
            string_field(&map, "request_id")?,
            string_field(&map, "action")?,
            list_field(&map, "packages")?,
        )),
        other => Err(format!("payload is {other}, not an object")),
    }
}

fn send_result(
    request_id: &str,
    ok: bool,
    output: String,
    error: String,
    reboot_required: bool,
) -> Message {
    let payload = PackageResultData {
        request_id: request_id.to_owned(),
        ok,
        output,
        error,
        reboot_required,
    };
    Message::with_data(MSG_PACKAGE_RESULT, request_id, &payload).unwrap_or_else(|err| {
        log::warn!("package: failed to marshal package.result: {err}");
        Message::bare(MSG_PACKAGE_RESULT, request_id)
    })
}

/// Handles one `package.action` message using `detect_reboot_required`.
pub(crate) fn handle(message: &Message, policy: &CommandPolicy, timeout: Duration) -> Message {
    handle_with_reboot(message, policy, timeout, detect_reboot_required)
}

pub(crate) fn handle_with_reboot<F>(
    message: &Message,
    policy: &CommandPolicy,
    timeout: Duration,
    reboot_required: F,
) -> Message
where
    F: Fn(&CommandPolicy) -> bool,
{
    let envelope = message.id.trim();
    let (raw_request_id, raw_action, raw_packages) = match decode_action(message) {
        Ok(decoded) => decoded,
        Err(error) => {
            log::warn!("package: invalid package.action request: {error}");
            return send_result(
                envelope,
                false,
                String::new(),
                "invalid package action request".to_owned(),
                false,
            );
        }
    };
    let mut request_id = raw_request_id.trim();
    if request_id.is_empty() {
        request_id = envelope;
    }
    if request_id.is_empty() || request_id.len() > MAX_REQUEST_ID_BYTES {
        return send_result(
            envelope,
            false,
            String::new(),
            "invalid package action request id".to_owned(),
            false,
        );
    }
    if !envelope.is_empty() && envelope != request_id {
        return send_result(
            envelope,
            false,
            String::new(),
            "package action request id mismatch".to_owned(),
            false,
        );
    }

    let mut action = raw_action.trim().to_lowercase();
    if action == "update" {
        action = "upgrade".to_owned();
    }
    if !matches!(action.as_str(), "install" | "remove" | "upgrade") {
        return send_result(
            request_id,
            false,
            String::new(),
            "invalid package action".to_owned(),
            false,
        );
    }

    let packages = match normalize_and_validate(&raw_packages) {
        Ok(packages) => packages,
        Err(error) => {
            return send_result(request_id, false, String::new(), error, false);
        }
    };
    if matches!(action.as_str(), "install" | "remove") && packages.is_empty() {
        return send_result(
            request_id,
            false,
            String::new(),
            "at least one package is required".to_owned(),
            false,
        );
    }

    match perform_action(policy, &action, &packages, timeout, reboot_required) {
        Ok(result) => send_result(
            request_id,
            true,
            result.output,
            String::new(),
            result.reboot_required,
        ),
        Err((result, error)) => send_result(
            request_id,
            false,
            result.output,
            error,
            result.reboot_required,
        ),
    }
}
