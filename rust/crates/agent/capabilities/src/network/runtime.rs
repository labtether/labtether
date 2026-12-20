//! Linux network command helpers (`netplan`, `nmcli`, `ip route`, `ping`),
//! ported from Go's `internal/agentcore/sysconfig/network_runtime_helpers.go`.

use std::collections::HashSet;
use std::time::Duration;

use labtether_agent_platform::command_exists;
use labtether_agent_platform::tool_output::gotext::{lossy, trim_space};
use labtether_agent_security::{CommandPolicy, RunRequest, go_outcome};

pub(crate) const ACTION_TIMEOUT: Duration = Duration::from_secs(60);
pub(crate) const CONNECTIVITY_TIMEOUT: Duration = Duration::from_secs(12);
pub(crate) const ROUTE_TIMEOUT: Duration = Duration::from_secs(5);
pub(crate) const NMCLI_LIST_TIMEOUT: Duration = Duration::from_secs(15);
const DEFAULT_PROBE_HOST: &str = "1.1.1.1";
const MAX_OUTPUT_BYTES: usize = 64 * 1024;

pub(crate) fn resolve_method(policy: &CommandPolicy, raw: &str) -> Result<&'static str, String> {
    let path = policy.search_path();
    match raw.trim().to_ascii_lowercase().as_str() {
        "" | "auto" => {
            if command_exists("netplan", path) {
                Ok("netplan")
            } else if command_exists("nmcli", path) {
                Ok("nmcli")
            } else {
                Err("no supported network tool found (expected netplan or nmcli)".to_owned())
            }
        }
        "netplan" => command_exists("netplan", path)
            .then_some("netplan")
            .ok_or_else(|| "netplan is not installed".to_owned()),
        "nmcli" => command_exists("nmcli", path)
            .then_some("nmcli")
            .ok_or_else(|| "nmcli is not installed".to_owned()),
        other => Err(format!(
            "invalid method {other:?}: must be auto, netplan, or nmcli"
        )),
    }
}

pub(crate) fn require_connectivity_probe(policy: &CommandPolicy) -> Result<(), String> {
    if !command_exists("ping", policy.search_path()) {
        return Err("cannot verify network connectivity: ping is not installed".to_owned());
    }
    Ok(())
}

pub(crate) fn verify_connectivity(policy: &CommandPolicy, raw_target: &str) -> Result<(), String> {
    require_connectivity_probe(policy)?;
    let (route_out, route_err) =
        run_cmd(policy, ROUTE_TIMEOUT, "ip", &["route", "show", "default"]);
    if let Err(err) = route_err {
        let trimmed = truncate_output(&route_out);
        return if trimmed.is_empty() {
            Err(format!("failed to query default route: {err}"))
        } else {
            Err(format!("failed to query default route: {trimmed}"))
        };
    }
    let default_route = String::from_utf8_lossy(&route_out)
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("")
        .to_owned();
    if default_route.is_empty() {
        return Err("no default route detected after apply".to_owned());
    }

    let mut target = raw_target.trim().to_owned();
    if target.is_empty() {
        target = parse_default_route_gateway(&default_route);
    }
    if target.is_empty() {
        target = DEFAULT_PROBE_HOST.to_owned();
    }
    let (ping_out, ping_err) = run_cmd(
        policy,
        CONNECTIVITY_TIMEOUT,
        "ping",
        &["-c", "1", "-W", "2", &target],
    );
    if let Err(err) = ping_err {
        let trimmed = truncate_output(&ping_out);
        return if trimmed.is_empty() {
            Err(format!("ping {target} failed: {err}"))
        } else {
            Err(format!("ping {target} failed: {trimmed}"))
        };
    }
    Ok(())
}

pub(crate) fn collect_active_nm_connections(policy: &CommandPolicy) -> Result<Vec<String>, String> {
    let (out, err) = run_cmd(
        policy,
        NMCLI_LIST_TIMEOUT,
        "nmcli",
        &["-t", "-f", "NAME", "connection", "show", "--active"],
    );
    if let Err(err) = err {
        let trimmed = truncate_output(&out);
        return if trimmed.is_empty() {
            Err(err)
        } else {
            Err(format!("{err}: {trimmed}"))
        };
    }
    let mut seen = HashSet::new();
    let mut connections = Vec::new();
    for line in String::from_utf8_lossy(&out).lines() {
        let name = line.trim();
        if !name.is_empty() && seen.insert(name.to_owned()) {
            connections.push(name.to_owned());
        }
    }
    Ok(connections)
}

pub(crate) fn activate_nm_connections(
    policy: &CommandPolicy,
    connections: &[String],
) -> (String, Result<(), String>) {
    if connections.is_empty() {
        return (
            String::new(),
            Err("no nmcli connections provided".to_owned()),
        );
    }
    let mut output = String::new();
    let mut first_err: Option<String> = None;
    for conn in connections {
        let conn = conn.trim();
        if conn.is_empty() {
            continue;
        }
        let (out, err) = run_cmd(policy, ACTION_TIMEOUT, "nmcli", &["connection", "up", conn]);
        let trimmed = truncate_output(&out);
        if !trimmed.is_empty() {
            if !output.is_empty() {
                output.push('\n');
            }
            output.push_str(&trimmed);
        }
        if let Err(err) = err
            && first_err.is_none()
        {
            first_err = Some(format!("nmcli connection up {conn} failed: {err}"));
        }
    }
    match first_err {
        Some(err) => (output, Err(err)),
        None => (output, Ok(())),
    }
}

pub(crate) fn run_cmd(
    policy: &CommandPolicy,
    timeout: Duration,
    program: &str,
    args: &[&str],
) -> (Vec<u8>, Result<(), String>) {
    let mut req = RunRequest::new(program, args.iter().copied());
    req.timeout = Some(timeout);
    let outcome = go_outcome(policy.run(&req), req.output_limit);
    let result = match outcome.error {
        None => Ok(()),
        Some(_) if outcome.timed_out => Err(format!("{program} timed out")),
        Some(err) => Err(err),
    };
    (outcome.output, result)
}

pub(crate) fn parse_default_route_gateway(route_line: &str) -> String {
    let fields: Vec<&str> = route_line.split_whitespace().collect();
    for pair in fields.windows(2) {
        if pair[0] == "via" {
            return pair[1].trim().to_owned();
        }
    }
    String::new()
}

pub(crate) fn truncate_output(payload: &[u8]) -> String {
    if payload.len() <= MAX_OUTPUT_BYTES {
        return lossy(trim_space(payload));
    }
    format!(
        "{}\n...output truncated",
        lossy(trim_space(&payload[..MAX_OUTPUT_BYTES]))
    )
}
