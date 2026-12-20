//! The Services page: `service.list` and `service.action`, ported from Go's
//! `HandleServiceList` / `HandleServiceAction`
//! (`internal/agentcore/backends/service_handler.go`) and `LinuxServiceBackend`
//! (`service_backend_systemd.go`).
//!
//! Every `systemctl` invocation runs through the command rules with Go's
//! timeout and the 8 MiB output limit: `systemctl list-unit-files` (10 s;
//! when it fails the list goes on without unit file states), `systemctl
//! list-units` (15 s), and `systemctl <action> <service>` (30 s).
//!
//! Registered only with `systemctl` in the agent's `PATH`: then
//! `cap_services=list,action` and `service_backend=systemd`. Without it
//! neither handler is registered, no `cap_services` is sent and
//! `service_backend=none`, so the Hub does not offer the page.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use labtether_agent_config::Settings;
use labtether_agent_core::Features;
use labtether_agent_platform::command_exists;
use labtether_agent_platform::tool_output::gotext::{lossy, trim_space};
use labtether_agent_platform::tool_output::services::{
    LIST_UNIT_FILES_ARGS, LIST_UNITS_ARGS, ServiceRow, parse_unit_files, parse_units,
};
use labtether_agent_security::{CommandPolicy, RunRequest, go_outcome};
use labtether_protocol::{
    MSG_SERVICE_ACTION, MSG_SERVICE_LIST, MSG_SERVICE_LISTED, MSG_SERVICE_RESULT,
    ServiceActionData, ServiceInfo, ServiceListData, ServiceListedData, ServiceResultData,
};

use crate::Commands;

/// Go's timeouts: `list-unit-files` 10 s, `list-units`
/// (`linuxServiceListTimeout`) 15 s, `action` (`linuxServiceActionTimeout`) 30 s.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Timeouts {
    pub unit_files: Duration,
    pub units: Duration,
    pub action: Duration,
}

pub(crate) const GO_TIMEOUTS: Timeouts = Timeouts {
    unit_files: Duration::from_secs(10),
    units: Duration::from_secs(15),
    action: Duration::from_secs(30),
};

pub fn register(features: &mut Features, _settings: &Settings, commands: &Commands) {
    let policy = Arc::clone(&commands.policy);
    if !command_exists("systemctl", policy.search_path()) {
        features.advertise("service_backend", "none");
        return;
    }
    let list_policy = Arc::clone(&policy);
    features.on_request(
        MSG_SERVICE_LIST,
        MSG_SERVICE_LISTED,
        request_id,
        move |request| answer(request, list_services(&list_policy, GO_TIMEOUTS)),
    );
    features.on_request(
        MSG_SERVICE_ACTION,
        MSG_SERVICE_RESULT,
        action_request_id,
        move |request| answer_action(request, &policy, GO_TIMEOUTS.action),
    );
    features.advertise("service_backend", "systemd");
}

fn request_id(request: &ServiceListData) -> &str {
    &request.request_id
}

fn action_request_id(request: &ServiceActionData) -> &str {
    &request.request_id
}

fn valid_service_action(action: &str) -> bool {
    matches!(action, "start" | "stop" | "restart" | "enable" | "disable")
}

fn systemctl(args: &[&str], timeout: Duration) -> RunRequest {
    let mut request = RunRequest::new("systemctl", args.iter().copied());
    request.timeout = Some(timeout);
    request
}

/// The services, or Go's error text. Blocks: run it on a worker thread.
pub(crate) fn list_services(
    policy: &CommandPolicy,
    timeouts: Timeouts,
) -> Result<Vec<ServiceRow>, String> {
    let files = systemctl(&LIST_UNIT_FILES_ARGS, timeouts.unit_files);
    let files = go_outcome(policy.run(&files), files.output_limit);
    let enabled = match files.error {
        None => parse_unit_files(&files.output),
        // Go drops the error and lists units without unit file states.
        Some(_) => HashMap::new(),
    };
    let units = systemctl(&LIST_UNITS_ARGS, timeouts.units);
    let units = go_outcome(policy.run(&units), units.output_limit);
    match units.error {
        None => Ok(parse_units(&units.output, &enabled)),
        Some(_) if units.timed_out => Err("systemctl list-units timed out".into()),
        Some(error) => Err(format!("systemctl list-units: {error}")),
    }
}

/// Go's `LinuxServiceBackend.PerformAction`: runs `systemctl <action> <service>`
/// through the command rules and returns trimmed output plus any error.
pub(crate) fn perform_action(
    policy: &CommandPolicy,
    action: &str,
    service: &str,
    timeout: Duration,
) -> (String, Option<String>) {
    let req = systemctl(&[action, service], timeout);
    let outcome = go_outcome(policy.run(&req), req.output_limit);
    let output = lossy(trim_space(&outcome.output));
    match outcome.error {
        None => (output, None),
        Some(_) if outcome.timed_out => (output, Some("systemctl timed out".into())),
        Some(error) => (output, Some(error)),
    }
}

/// Go's `HandleServiceAction`: validates action & service name, runs
/// `systemctl`, and builds `service.result`.
pub(crate) fn answer_action(
    request: ServiceActionData,
    policy: &CommandPolicy,
    timeout: Duration,
) -> ServiceResultData {
    let action = request.action.trim();
    if !valid_service_action(action) {
        return ServiceResultData {
            request_id: request.request_id,
            ok: false,
            output: String::new(),
            error: format!(
                "invalid action {:?}: must be start, stop, restart, enable, or disable",
                request.action
            ),
        };
    }
    let service = request.service.trim();
    if service.is_empty() {
        return ServiceResultData {
            request_id: request.request_id,
            ok: false,
            output: String::new(),
            error: "service name is required".to_owned(),
        };
    }
    let (output, error) = perform_action(policy, action, service, timeout);
    match error {
        None => ServiceResultData {
            request_id: request.request_id,
            ok: true,
            output,
            error: String::new(),
        },
        Some(error) => {
            log::warn!("service: {action} {service} failed: {error}");
            ServiceResultData {
                request_id: request.request_id,
                ok: false,
                output,
                error,
            }
        }
    }
}

fn service_info(row: ServiceRow) -> ServiceInfo {
    ServiceInfo {
        name: row.name,
        description: row.description,
        active_state: row.active_state,
        sub_state: row.sub_state,
        enabled: row.enabled,
        load_state: row.load_state,
    }
}

/// The reply for `request`: the services, or the error and none.
pub(crate) fn answer(
    request: ServiceListData,
    list: Result<Vec<ServiceRow>, String>,
) -> ServiceListedData {
    match list {
        Ok(rows) => ServiceListedData {
            request_id: request.request_id,
            services: rows.into_iter().map(service_info).collect(),
            error: String::new(),
        },
        Err(error) => {
            log::warn!("service: failed to collect services: {error}");
            ServiceListedData {
                request_id: request.request_id,
                services: Vec::new(),
                error,
            }
        }
    }
}
