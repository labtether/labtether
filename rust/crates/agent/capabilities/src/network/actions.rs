//! Linux network actions (`snapshot`, `apply`, `rollback`) via `netplan` or
//! `nmcli`, ported from Go's `internal/agentcore/sysconfig/network_handler.go`
//! and `network_backend_linuxpath_actions.go`.

use std::sync::{Arc, Mutex};

use labtether_agent_config::Settings;
use labtether_agent_core::Features;
use labtether_agent_platform::command_exists;
use labtether_agent_security::CommandPolicy;
use labtether_protocol::{
    MSG_NETWORK_ACTION, MSG_NETWORK_RESULT, NetworkActionData, NetworkResultData,
};

use super::backup::{backup_netplan_config, restore_netplan_config};
use super::runtime::{
    ACTION_TIMEOUT, activate_nm_connections, collect_active_nm_connections,
    require_connectivity_probe, resolve_method, run_cmd, truncate_output, verify_connectivity,
};
use crate::Commands;

#[derive(Default)]
struct RollbackState {
    last_method: String,
    last_netplan_backup: String,
    netplan_baseline: String,
    last_applied_netplan: String,
    last_nm_connections: Vec<String>,
}

pub(crate) type BackupFn = Box<dyn Fn() -> Result<String, String> + Send + Sync>;
pub(crate) type RestoreFn = Box<dyn Fn(&str) -> Result<(), String> + Send + Sync>;

pub(crate) struct NetplanHooks {
    pub backup: BackupFn,
    pub restore: RestoreFn,
}

impl Default for NetplanHooks {
    fn default() -> Self {
        Self {
            backup: Box::new(backup_netplan_config),
            restore: Box::new(restore_netplan_config),
        }
    }
}

pub(crate) struct NetworkActionManager {
    policy: Arc<CommandPolicy>,
    hooks: NetplanHooks,
    action_mu: Mutex<()>,
    state: Mutex<RollbackState>,
}

impl NetworkActionManager {
    pub(crate) fn new(policy: Arc<CommandPolicy>, hooks: NetplanHooks) -> Self {
        Self {
            policy,
            hooks,
            action_mu: Mutex::new(()),
            state: Mutex::new(RollbackState::default()),
        }
    }

    pub(crate) fn handle(&self, req: NetworkActionData) -> NetworkResultData {
        match req.action.trim().to_ascii_lowercase().as_str() {
            "snapshot" => self.handle_snapshot(req),
            "apply" => self.handle_apply(req),
            "rollback" => self.handle_rollback(req),
            _ => NetworkResultData {
                request_id: req.request_id,
                error: "invalid action: must be apply or rollback".to_owned(),
                ..NetworkResultData::default()
            },
        }
    }

    fn handle_snapshot(&self, req: NetworkActionData) -> NetworkResultData {
        let mut result = NetworkResultData {
            request_id: req.request_id,
            ..NetworkResultData::default()
        };
        let method = match resolve_method(&self.policy, &req.method) {
            Ok(method) => method,
            Err(err) => {
                result.error = err;
                return result;
            }
        };
        if method != "netplan" {
            result.error = "pre-edit network snapshots are supported only for netplan".to_owned();
            return result;
        }
        let _guard = self.action_mu.lock().unwrap_or_else(|e| e.into_inner());
        match (self.hooks.backup)() {
            Ok(backup_ref) => {
                let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
                state.netplan_baseline = backup_ref.clone();
                state.last_method.clear();
                state.last_netplan_backup.clear();
                state.last_applied_netplan.clear();
                result.rollback_reference = backup_ref;
                result.ok = true;
            }
            Err(err) => {
                result.error = format!("failed to save pre-edit netplan snapshot: {err}");
            }
        }
        result
    }

    fn handle_apply(&self, req: NetworkActionData) -> NetworkResultData {
        let _guard = self.action_mu.lock().unwrap_or_else(|e| e.into_inner());
        let mut result = NetworkResultData {
            request_id: req.request_id,
            ..NetworkResultData::default()
        };
        let method = match resolve_method(&self.policy, &req.method) {
            Ok(method) => method,
            Err(err) => {
                result.error = err;
                return result;
            }
        };
        if let Err(err) = require_connectivity_probe(&self.policy) {
            result.error = err;
            return result;
        }
        match method {
            "netplan" => self.apply_netplan(&req.verify_target, result),
            "nmcli" => self.apply_nmcli(&req.connection, &req.verify_target, result),
            other => {
                result.error = format!("unsupported method {other:?}");
                result
            }
        }
    }

    fn apply_netplan(
        &self,
        verify_target: &str,
        mut result: NetworkResultData,
    ) -> NetworkResultData {
        let backup_ref = self
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .netplan_baseline
            .trim()
            .to_owned();
        if backup_ref.is_empty() {
            result.error = "no pre-change netplan snapshot is available; save a snapshot before editing network files".to_owned();
            return result;
        }
        let staged_ref = match (self.hooks.backup)() {
            Ok(staged) => staged,
            Err(err) => {
                result.error = format!("failed to snapshot staged netplan configuration: {err}");
                return result;
            }
        };
        result.rollback_reference = backup_ref.clone();
        {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state.last_method = "netplan".to_owned();
            state.last_netplan_backup = backup_ref;
            state.last_applied_netplan = staged_ref.clone();
            state.netplan_baseline.clear();
            state.last_nm_connections.clear();
        }

        let (out, run_err) = run_cmd(&self.policy, ACTION_TIMEOUT, "netplan", &["apply"]);
        result.output = truncate_output(&out);
        if let Err(err) = run_err {
            return self.finish_netplan_rollback(
                result,
                &staged_ref,
                &format!("netplan apply failed ({err})"),
            );
        }
        if let Err(err) = verify_connectivity(&self.policy, verify_target) {
            return self.finish_netplan_rollback(
                result,
                &staged_ref,
                &format!("connectivity verification failed ({err})"),
            );
        }
        result.ok = true;
        result
    }

    fn finish_netplan_rollback(
        &self,
        mut result: NetworkResultData,
        staged_ref: &str,
        reason: &str,
    ) -> NetworkResultData {
        let (rollback_out, rollback_err) = self.rollback_netplan(staged_ref);
        result.rollback_attempted = true;
        result.rollback_output = rollback_out;
        result.rollback_succeeded = rollback_err.is_ok();
        result.error = match rollback_err {
            Ok(()) => format!("{reason}; rollback applied"),
            Err(err) => format!("{reason}; rollback failed: {err}"),
        };
        result
    }

    fn apply_nmcli(
        &self,
        connection: &str,
        verify_target: &str,
        mut result: NetworkResultData,
    ) -> NetworkResultData {
        let active = match collect_active_nm_connections(&self.policy) {
            Ok(active) => active,
            Err(err) => {
                result.error = format!("failed to snapshot active network connections: {err}");
                return result;
            }
        };
        {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state.last_method = "nmcli".to_owned();
            state.last_nm_connections = active;
            state.last_netplan_backup.clear();
        }

        let conn = connection.trim();
        let args: Vec<&str> = if conn.is_empty() {
            vec!["connection", "reload"]
        } else {
            vec!["connection", "up", conn]
        };
        let (out, run_err) = run_cmd(&self.policy, ACTION_TIMEOUT, "nmcli", &args);
        result.output = truncate_output(&out);
        if let Err(err) = run_err {
            result.error = format!("nmcli {} failed: {err}", args.join(" "));
            return result;
        }
        if let Err(err) = verify_connectivity(&self.policy, verify_target) {
            let (rollback_out, rollback_err) = self.rollback_nmcli();
            result.rollback_attempted = true;
            result.rollback_output = rollback_out;
            result.rollback_succeeded = rollback_err.is_ok();
            result.error = match rollback_err {
                Ok(()) => format!("connectivity verification failed ({err}); rollback applied"),
                Err(rerr) => {
                    format!("connectivity verification failed ({err}); rollback failed: {rerr}")
                }
            };
            return result;
        }
        result.ok = true;
        result
    }

    fn handle_rollback(&self, req: NetworkActionData) -> NetworkResultData {
        let _guard = self.action_mu.lock().unwrap_or_else(|e| e.into_inner());
        let mut result = NetworkResultData {
            request_id: req.request_id,
            ..NetworkResultData::default()
        };
        let mut method = req.method.trim().to_ascii_lowercase();
        if method.is_empty() || method == "auto" {
            method = self
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .last_method
                .clone();
        }
        if method.is_empty() {
            result.error = "no rollback snapshot is available yet".to_owned();
            return result;
        }
        result.rollback_attempted = true;
        match method.as_str() {
            "netplan" => {
                let (applied_ref, backup_ref) = {
                    let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
                    (
                        state.last_applied_netplan.clone(),
                        state.last_netplan_backup.clone(),
                    )
                };
                let (output, err) = self.rollback_netplan(&applied_ref);
                result.rollback_output = output;
                result.rollback_succeeded = err.is_ok();
                result.ok = err.is_ok();
                if let Err(err) = err {
                    result.error = err;
                }
                result.rollback_reference = backup_ref;
                result
            }
            "nmcli" => {
                let (output, err) = self.rollback_nmcli();
                result.rollback_output = output;
                result.rollback_succeeded = err.is_ok();
                result.ok = err.is_ok();
                if let Err(err) = err {
                    result.error = err;
                }
                result
            }
            other => {
                result.error = format!("invalid rollback method {other:?}");
                result
            }
        }
    }

    fn rollback_netplan(&self, applied_ref: &str) -> (String, Result<(), String>) {
        let backup_ref = self
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .last_netplan_backup
            .trim()
            .to_owned();
        if backup_ref.is_empty() {
            return (
                String::new(),
                Err("no netplan backup reference is available".to_owned()),
            );
        }
        if applied_ref.trim().is_empty() {
            return (
                String::new(),
                Err("no applied netplan snapshot is available for rollback".to_owned()),
            );
        }
        if let Err(err) = (self.hooks.restore)(&backup_ref) {
            return (String::new(), Err(format!("restore netplan backup: {err}")));
        }
        let (out, err) = run_cmd(
            &self.policy,
            ACTION_TIMEOUT,
            "netplan",
            &["apply", "--state", applied_ref],
        );
        let output = truncate_output(&out);
        if let Err(err) = err {
            return (
                output,
                Err(format!("netplan apply after restore failed: {err}")),
            );
        }
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .netplan_baseline
            .clear();
        (output, Ok(()))
    }

    fn rollback_nmcli(&self) -> (String, Result<(), String>) {
        let connections = self
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .last_nm_connections
            .clone();
        if connections.is_empty() {
            return (
                String::new(),
                Err("no active nmcli connection snapshot is available".to_owned()),
            );
        }
        activate_nm_connections(&self.policy, &connections)
    }
}

pub fn register_actions(features: &mut Features, _settings: &Settings, commands: &Commands) {
    let policy = Arc::clone(&commands.policy);
    let path = policy.search_path();
    let backend = if command_exists("netplan", path) {
        "netplan"
    } else if command_exists("nmcli", path) {
        "nmcli"
    } else {
        features.advertise("network_action_backend", "none");
        return;
    };
    let manager = Arc::new(NetworkActionManager::new(policy, NetplanHooks::default()));
    features.on_request(
        MSG_NETWORK_ACTION,
        MSG_NETWORK_RESULT,
        action_request_id,
        move |req| manager.handle(req),
    );
    features.advertise("network_action_backend", backend);
}

fn action_request_id(req: &NetworkActionData) -> &str {
    &req.request_id
}
