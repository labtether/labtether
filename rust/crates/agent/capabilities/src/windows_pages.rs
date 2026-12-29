//! Windows Services and Processes capability pages backed by native Win32 APIs.

#![cfg(target_os = "windows")]

use labtether_agent_config::Settings;
use labtether_agent_core::Features;
use labtether_agent_platform::windows::{
    ServiceRuntimeState, query_windows_service_state, restart_windows_service,
    start_windows_service, stop_windows_service,
};
use labtether_protocol::{
    MSG_PROCESS_LIST, MSG_PROCESS_LISTED, MSG_SERVICE_ACTION, MSG_SERVICE_LIST, MSG_SERVICE_LISTED,
    MSG_SERVICE_RESULT, ProcessInfo, ProcessListData, ProcessListedData, ServiceActionData,
    ServiceInfo, ServiceListData, ServiceListedData, ServiceResultData,
};

use crate::windows_caps::{
    collect_windows_processes, collect_windows_services, validate_windows_service_action,
};

const DEFAULT_PROCESS_LIMIT: usize = 25;
const MAX_PROCESS_LIMIT: usize = 200;

pub fn register(features: &mut Features, _settings: &Settings) {
    features.on_request(
        MSG_SERVICE_LIST,
        MSG_SERVICE_LISTED,
        |req: &ServiceListData| &req.request_id,
        handle_service_list,
    );
    features.on_request(
        MSG_SERVICE_ACTION,
        MSG_SERVICE_RESULT,
        |req: &ServiceActionData| &req.request_id,
        handle_service_action,
    );
    features.on_request(
        MSG_PROCESS_LIST,
        MSG_PROCESS_LISTED,
        |req: &ProcessListData| &req.request_id,
        handle_process_list,
    );
    features.advertise("service_backend", "scm");
}

fn state_fields(state: ServiceRuntimeState) -> (&'static str, &'static str) {
    match state {
        ServiceRuntimeState::Running => ("active", "running"),
        ServiceRuntimeState::Stopped => ("inactive", "stopped"),
        ServiceRuntimeState::StartPending => ("activating", "start-pending"),
        ServiceRuntimeState::StopPending => ("deactivating", "stop-pending"),
        ServiceRuntimeState::Unknown => ("unknown", "unknown"),
    }
}

fn handle_service_list(req: ServiceListData) -> ServiceListedData {
    match collect_windows_services() {
        Ok(list) => ServiceListedData {
            request_id: req.request_id,
            services: list
                .into_iter()
                .map(|svc| {
                    let (active_state, sub_state) = state_fields(svc.state);
                    ServiceInfo {
                        name: svc.name,
                        description: svc.display_name,
                        active_state: active_state.to_owned(),
                        sub_state: sub_state.to_owned(),
                        enabled: String::new(),
                        load_state: "loaded".to_owned(),
                    }
                })
                .collect(),
            error: String::new(),
        },
        Err(err) => {
            log::warn!("windows services: failed to enumerate: {err}");
            ServiceListedData {
                request_id: req.request_id,
                services: Vec::new(),
                error: err.to_string(),
            }
        }
    }
}

fn handle_service_action(req: ServiceActionData) -> ServiceResultData {
    let service = req.service.trim();
    let action = req.action.trim();
    let (verb, name) = match validate_windows_service_action(service, action) {
        Ok(validated) => validated,
        Err(err) => {
            return ServiceResultData {
                request_id: req.request_id,
                ok: false,
                output: String::new(),
                error: err,
            };
        }
    };

    let outcome = match verb {
        "start" => start_windows_service(&name).map(|()| format!("{name}: started")),
        "stop" => stop_windows_service(&name).map(|()| format!("{name}: stopped")),
        "restart" => restart_windows_service(&name).map(|()| format!("{name}: restarted")),
        "query" => query_windows_service_state(&name).map(|st| format!("{name}: {}", st.as_str())),
        _ => Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "unsupported service action",
        )),
    };

    match outcome {
        Ok(output) => ServiceResultData {
            request_id: req.request_id,
            ok: true,
            output,
            error: String::new(),
        },
        Err(err) => ServiceResultData {
            request_id: req.request_id,
            ok: false,
            output: String::new(),
            error: err.to_string(),
        },
    }
}

fn handle_process_list(req: ProcessListData) -> ProcessListedData {
    let limit = if req.limit <= 0 {
        DEFAULT_PROCESS_LIMIT
    } else {
        usize::try_from(req.limit)
            .unwrap_or(MAX_PROCESS_LIMIT)
            .min(MAX_PROCESS_LIMIT)
    };
    match collect_windows_processes(MAX_PROCESS_LIMIT) {
        Ok(mut procs) => {
            if req.sort_by == "cpu" {
                procs.sort_by(|a, b| {
                    b.cpu_seconds
                        .partial_cmp(&a.cpu_seconds)
                        .unwrap_or(std::cmp::Ordering::Equal)
                        .then_with(|| a.pid.cmp(&b.pid))
                });
            }
            procs.truncate(limit);
            ProcessListedData {
                request_id: req.request_id,
                processes: procs
                    .into_iter()
                    .map(|p| ProcessInfo {
                        pid: i64::from(p.pid),
                        name: p.name.clone(),
                        user: String::new(),
                        cpu_pct: p.cpu_seconds,
                        mem_pct: 0.0,
                        // KiB, as on Linux.
                        mem_rss: i64::try_from(p.working_set_bytes / 1024).unwrap_or(i64::MAX),
                        command: p.name,
                    })
                    .collect(),
                error: String::new(),
            }
        }
        Err(err) => {
            log::warn!("windows processes: failed to enumerate: {err}");
            ProcessListedData {
                request_id: req.request_id,
                processes: Vec::new(),
                error: err.to_string(),
            }
        }
    }
}
