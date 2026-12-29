//! Native Windows Service runtime and self-update supervisor for `labtether-agent-rs`.
//!
//! Normal boots run the v3 agent directly in-process inside Windows SCM (zero
//! `cmd.exe` wrapper, zero child process). When an update is staged, the service
//! runs `previous.exe start-guard` and supervises the trial child process so crashes
//! or failed trials automatically roll back before handing steady-state execution
//! back to SCM.

#![cfg_attr(not(target_os = "windows"), allow(dead_code))]

use std::path::PathBuf;

use labtether_agent_config::Environment;
use labtether_agent_update::{Layout, Record, SERVICE_VARIABLE};

#[cfg(target_os = "windows")]
use std::fs::{self, OpenOptions};
#[cfg(target_os = "windows")]
use std::os::windows::process::CommandExt;
#[cfg(target_os = "windows")]
use std::path::Path;
#[cfg(target_os = "windows")]
use std::process::{Child, Command, ExitCode, Stdio};
#[cfg(target_os = "windows")]
use std::time::{Duration, Instant};

#[cfg(target_os = "windows")]
use labtether_agent_windows_sys::service_host::{
    ERROR_NOT_SERVICE_CONTROLLER, ServiceExitCode, ServiceStatusHandle, StopSignal, run_service,
};

#[cfg(target_os = "windows")]
use crate::{V3StopReason, hostname, logger, start_v3_runtime_with_stop, v3_mode, v3_setup};

pub const WINDOWS_SERVICE_MARKER: &str = "windows-service";
pub const STOP_ON_STDIN_EOF_VAR: &str = "LABTETHER_STOP_ON_STDIN_EOF";
const LOG_FILE_VAR: &str = "LABTETHER_LOG_FILE";
#[cfg(target_os = "windows")]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
#[cfg(target_os = "windows")]
const CHILD_STOP_TIMEOUT: Duration = Duration::from_secs(10);
#[cfg(target_os = "windows")]
const CHILD_POLL_INTERVAL: Duration = Duration::from_millis(200);
#[cfg(target_os = "windows")]
const TRIAL_RETRY_DELAY: Duration = Duration::from_secs(2);
#[cfg(target_os = "windows")]
const MAX_SPAWN_FAILURES: u32 = 4;

/// Ensures `LABTETHER_SERVICE` carries `marker` unless already set in `env`.
pub fn with_service_marker(env: Environment, marker: &str) -> Environment {
    if env.get(SERVICE_VARIABLE).is_some() {
        return env;
    }
    let mut pairs: Vec<(String, String)> = env
        .raw_pairs()
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect();
    pairs.push((SERVICE_VARIABLE.to_owned(), marker.to_owned()));
    Environment::from_pairs(pairs)
}

/// Resolves the Windows Service log file path (`LABTETHER_LOG_FILE` or `<ProgramData>\LabTether\agent.log`).
pub fn default_windows_log_path(env: &Environment) -> PathBuf {
    if let Some(raw) = env.get(LOG_FILE_VAR) {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    let base = labtether_agent_platform::windows::windows_default_config_dir(
        env.get("ProgramData").or_else(|| env.get("PROGRAMDATA")),
    );
    base.join("agent.log")
}

/// Returns true when a staged update (`previous.exe` + open record) is waiting for `start-guard`.
pub fn has_open_update(layout: &Layout) -> bool {
    layout.previous().exists() && Record::read(layout).is_some_and(|record| record.is_open())
}

/// Returns true once a supervised update has settled (`previous.exe` removed and no open record).
pub fn is_update_settled(layout: &Layout) -> bool {
    !layout.previous().exists() && Record::read(layout).is_none_or(|record| !record.is_open())
}

/// Entrypoint for `labtether-agent-rs service run` invoked by Windows SCM.
#[cfg(target_os = "windows")]
pub fn run_windows_service(service_name: &str) -> ExitCode {
    let hub_env = with_service_marker(v3_setup::load_environment(false), WINDOWS_SERVICE_MARKER);
    let log_path = default_windows_log_path(&hub_env);
    logger::init_with_file(
        labtether_agent_config::LogLevel::Info,
        Some(log_path.clone()),
    );

    let name = service_name.to_owned();
    let result = run_service(&name, move |status, stop| {
        run_service_body(hub_env, log_path, status, stop)
    });

    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) if err.raw_os_error() == Some(ERROR_NOT_SERVICE_CONTROLLER) => {
            eprintln!(
                "labtether-agent-rs: 'service run' must be started by the Windows Service Control Manager."
            );
            ExitCode::FAILURE
        }
        Err(err) => {
            eprintln!("labtether-agent-rs: Windows service dispatcher failed: {err}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(target_os = "windows")]
fn run_service_body(
    hub_env: Environment,
    log_path: PathBuf,
    status: ServiceStatusHandle,
    stop: StopSignal,
) -> ServiceExitCode {
    status.set_running();
    let layout = Layout::of_running_program();

    if let Ok(ref layout) = layout
        && has_open_update(layout)
    {
        log::info!("open agent update detected at service start; entering update supervisor");
        return supervise_update(layout, &log_path, &status, &stop);
    }

    let host_name = hostname();
    let updates = crate::v3_update::AgentUpdates::begin(&hub_env, crate::VERSION);
    let v3_cfg = match v3_mode::v3_config_from(&hub_env, &host_name, crate::VERSION) {
        Ok(Some(cfg)) => cfg,
        Ok(None) => {
            log::error!(
                "v3 Hub connection is not configured in agent.env (set LABTETHER_HUB_URL and token)"
            );
            return ServiceExitCode::ServiceSpecific(1);
        }
        Err(err) => {
            log::error!("failed to load v3 agent configuration: {err}");
            return ServiceExitCode::ServiceSpecific(1);
        }
    };

    logger::init_with_file(v3_cfg.log_level, Some(log_path.clone()));
    // Bridge SCM stop via a oneshot channel instead of `spawn_blocking`, so dropping
    // the Tokio runtime on `RestartForUpdate` never blocks on a parked blocking thread.
    let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
    stop.on_stop(move || {
        let _ = stop_tx.send(());
    });
    let stop_future = async move {
        let _ = stop_rx.await;
    };

    match start_v3_runtime_with_stop(v3_cfg, updates, &hub_env, &host_name, stop_future) {
        V3StopReason::Stopped => {
            if stop.is_stopped() {
                ServiceExitCode::Ok
            } else {
                ServiceExitCode::ServiceSpecific(1)
            }
        }
        V3StopReason::RestartForUpdate => match layout {
            Ok(layout) => {
                log::info!("agent stopped for staged update; supervising update swap");
                supervise_update(&layout, &log_path, &status, &stop)
            }
            Err(err) => {
                log::error!("update layout unavailable during restart: {err}");
                ServiceExitCode::ServiceSpecific(1)
            }
        },
        V3StopReason::Failed => ServiceExitCode::ServiceSpecific(1),
    }
}

#[cfg(target_os = "windows")]
fn supervise_update(
    layout: &Layout,
    log_path: &Path,
    status: &ServiceStatusHandle,
    stop: &StopSignal,
) -> ServiceExitCode {
    let mut spawn_failures = 0u32;

    while !stop.is_stopped() {
        let previous = layout.previous();
        if previous.exists() {
            run_start_guard(&previous, log_path);
        }

        let mut child = match spawn_trial_child(layout.program(), log_path) {
            Ok(child) => {
                spawn_failures = 0;
                child
            }
            Err(err) => {
                spawn_failures += 1;
                log::error!("failed to start supervised agent binary: {err}");
                if spawn_failures >= MAX_SPAWN_FAILURES {
                    return ServiceExitCode::ServiceSpecific(1);
                }
                if stop.wait_timeout(TRIAL_RETRY_DELAY) {
                    return ServiceExitCode::Ok;
                }
                continue;
            }
        };

        let mut child_stdin = child.stdin.take();
        let exited_cleanly = loop {
            match child.try_wait() {
                Ok(Some(exit)) => break Some(exit),
                Ok(None) => {}
                Err(err) => {
                    log::error!("failed to poll supervised agent child: {err}");
                    stop_child_gracefully(&mut child, child_stdin.take(), status);
                    break None;
                }
            }
            if stop.wait_timeout(CHILD_POLL_INTERVAL) {
                stop_child_gracefully(&mut child, child_stdin.take(), status);
                return ServiceExitCode::Ok;
            }
            // Once the trial confirms (or rolls back and settles), hand steady-state
            // execution back to SCM so the settled binary runs directly in-process.
            if is_update_settled(layout) {
                log::info!(
                    "agent update settled; restarting via Windows SCM to run settled binary directly"
                );
                stop_child_gracefully(&mut child, child_stdin.take(), status);
                return ServiceExitCode::ServiceSpecific(1);
            }
        };
        drop(child_stdin);

        if stop.is_stopped() {
            return ServiceExitCode::Ok;
        }
        if let Some(exit) = exited_cleanly {
            log::info!("supervised agent child exited with {exit}");
        }

        if layout.previous().exists() {
            if stop.wait_timeout(TRIAL_RETRY_DELAY) {
                return ServiceExitCode::Ok;
            }
            continue;
        }

        return ServiceExitCode::ServiceSpecific(1);
    }

    ServiceExitCode::Ok
}

#[cfg(target_os = "windows")]
fn stop_child_gracefully(
    child: &mut Child,
    child_stdin: Option<std::process::ChildStdin>,
    status: &ServiceStatusHandle,
) {
    status.set_stop_pending(15_000);
    // Closing the stdin pipe wakes `wait_for_windows_shutdown` in the child immediately.
    drop(child_stdin);
    let deadline = Instant::now() + CHILD_STOP_TIMEOUT;
    let mut last_hint = Instant::now();
    while Instant::now() < deadline {
        if matches!(child.try_wait(), Ok(Some(_)) | Err(_)) {
            return;
        }
        if last_hint.elapsed() >= Duration::from_secs(2) {
            status.set_stop_pending(15_000);
            last_hint = Instant::now();
        }
        std::thread::sleep(CHILD_POLL_INTERVAL);
    }
    log::warn!("supervised agent child did not exit within 10s; terminating");
    let _ = child.kill();
    let _ = child.wait();
}

#[cfg(target_os = "windows")]
fn open_log_stdio(log_path: &Path) -> (Stdio, Stdio) {
    if let Some(parent) = log_path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let Ok(out) = OpenOptions::new().create(true).append(true).open(log_path) else {
        return (Stdio::null(), Stdio::null());
    };
    let err = out
        .try_clone()
        .map(Stdio::from)
        .unwrap_or_else(|_| Stdio::null());
    (Stdio::from(out), err)
}

/// Runs the known-good `previous.exe start-guard` binary beside the installed agent.
#[cfg(target_os = "windows")]
#[allow(clippy::disallowed_methods)]
fn run_start_guard(previous: &Path, log_path: &Path) {
    let (stdout, stderr) = open_log_stdio(log_path);
    let mut cmd = Command::new(previous);
    cmd.arg("start-guard")
        .stdin(Stdio::null())
        .stdout(stdout)
        .stderr(stderr)
        .creation_flags(CREATE_NO_WINDOW);
    match cmd.status() {
        Ok(status) => log::info!("start-guard finished with {status}"),
        Err(err) => log::error!("failed to run {}: {err}", previous.display()),
    }
}

/// Starts the installed agent binary under the service's update supervisor.
///
/// The child logs through `LABTETHER_LOG_FILE` (with size rotation) rather than
/// holding an open stdio handle on `agent.log`, which would block log rotation on Windows.
#[cfg(target_os = "windows")]
#[allow(clippy::disallowed_methods)]
fn spawn_trial_child(program: &Path, log_path: &Path) -> std::io::Result<Child> {
    let mut cmd = Command::new(program);
    cmd.env(SERVICE_VARIABLE, WINDOWS_SERVICE_MARKER)
        .env(LOG_FILE_VAR, log_path)
        .env(STOP_ON_STDIN_EOF_VAR, "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW);
    cmd.spawn()
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use labtether_agent_config::Environment;

    use super::{WINDOWS_SERVICE_MARKER, default_windows_log_path, with_service_marker};

    /// Risk: omitting `LABTETHER_SERVICE=windows-service` inside native Windows Service
    /// mode would disable Hub-driven self-updates (`Standing::Reinstall`).
    #[test]
    fn service_marker_is_injected_without_overriding_explicit_value() {
        let empty = Environment::from_pairs(Vec::<(String, String)>::new());
        let tagged = with_service_marker(empty, WINDOWS_SERVICE_MARKER);
        assert_eq!(tagged.get("LABTETHER_SERVICE"), Some("windows-service"));

        let preset = Environment::from_pairs([("LABTETHER_SERVICE", "task")]);
        let kept = with_service_marker(preset, WINDOWS_SERVICE_MARKER);
        assert_eq!(kept.get("LABTETHER_SERVICE"), Some("task"));
    }

    /// Risk: wrong default Windows log path would hide service diagnostics from
    /// `Get-Content -Tail 50 C:\ProgramData\LabTether\agent.log`.
    #[test]
    fn default_windows_log_path_respects_override_and_programdata() {
        let custom = Environment::from_pairs([("LABTETHER_LOG_FILE", "/tmp/custom-agent.log")]);
        assert_eq!(
            default_windows_log_path(&custom),
            PathBuf::from("/tmp/custom-agent.log")
        );

        let pd = Environment::from_pairs([("ProgramData", r"D:\ProgramData")]);
        let path = default_windows_log_path(&pd);
        assert!(
            path.to_string_lossy().ends_with("agent.log"),
            "unexpected path: {}",
            path.display()
        );
        assert!(
            path.to_string_lossy().contains("LabTether"),
            "unexpected path: {}",
            path.display()
        );
    }
}
