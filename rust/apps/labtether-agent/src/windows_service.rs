//! Native Windows Service runtime and self-update supervisor for `labtether-agent-rs`.
//!
//! Normal boots run the v3 agent directly in-process inside Windows SCM (zero
//! `cmd.exe` wrapper, zero child process).
//!
//! While an update is open, SCM starts the earlier program, `previous.exe service run`, and
//! that runs the new agent as its child. So a service or a computer that stops at any moment
//! starts with a program that works, which counts the starts of the new one and goes back:
//!
//! 1. The agent's own program finds the staged update, points the service at `previous.exe`
//!    and ends. SCM's recovery starts the service again.
//! 2. `previous.exe` decides with the guard which program its child is, until the update ended.
//! 3. It points the service at the agent's own program again and ends. That program removes it.

#![cfg_attr(not(target_os = "windows"), allow(dead_code))]

use std::path::PathBuf;

use labtether_agent_config::Environment;
use labtether_agent_update::{Layout, Record, SERVICE_VARIABLE};
#[cfg(target_os = "windows")]
use labtether_agent_update::{guard, start, trial};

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

/// Whether an update is ready or on trial.
pub fn has_open_update(layout: &Layout) -> bool {
    Record::read(layout).is_some_and(|record| record.is_open())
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
    let own = std::env::current_exe().ok();
    if let Some(layout) = own.as_deref().and_then(guard::layout_beside) {
        return supervise_update(&layout, &log_path, &status, &stop);
    }
    let layout = Layout::of_running_program();
    if let Ok(layout) = &layout
        && layout.previous().exists()
        && has_open_update(layout)
        && hand_to_previous(layout)
    {
        return RESTART;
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
        // Without the change the next start finds the update and tries it again.
        V3StopReason::RestartForUpdate => {
            log::info!("agent stopped for its update");
            if let Ok(layout) = &layout {
                hand_to_previous(layout);
            }
            RESTART
        }
        V3StopReason::Failed => ServiceExitCode::ServiceSpecific(1),
    }
}

/// SCM starts the service again after this, from the program that it is pointed at then.
#[cfg(target_os = "windows")]
const RESTART: ServiceExitCode = ServiceExitCode::ServiceSpecific(1);

/// Points the service at the earlier program before anything of the agent is replaced. When
/// Windows does not allow it there is no update, because a bad one could not be undone.
#[cfg(target_os = "windows")]
fn hand_to_previous(layout: &Layout) -> bool {
    match start::from(&layout.previous()) {
        Ok(()) => true,
        Err(err) => {
            log::error!("not updated: {err}");
            trial::cancel(layout, &err);
            false
        }
    }
}

/// Runs as `previous.exe` and keeps an agent running until the update ended.
#[cfg(target_os = "windows")]
fn supervise_update(
    layout: &Layout,
    log_path: &Path,
    status: &ServiceStatusHandle,
    stop: &StopSignal,
) -> ServiceExitCode {
    let mut spawn_failures = 0u32;

    while !stop.is_stopped() {
        let decision = guard::run(layout);
        log::info!("update: {decision:?}");
        if matches!(decision, guard::Decision::WentBack(_)) {
            // This is the earlier program, so it can write down how the update ended.
            trial::look(layout);
        }
        let is_settled = !has_open_update(layout) && layout.program().is_file();
        if is_settled {
            match start::from(layout.program()) {
                Ok(()) => return RESTART,
                // The agent runs as a child then, and the next start tries it again.
                Err(err) => log::error!("{err}"),
            }
        }
        let is_stuck = matches!(decision, guard::Decision::Stuck(_)) || !layout.program().is_file();
        let program = if is_stuck {
            layout.previous()
        } else {
            layout.program().to_owned()
        };
        let mut child = match spawn_child(&program, is_stuck, log_path) {
            Ok(child) => {
                spawn_failures = 0;
                child
            }
            Err(err) => {
                spawn_failures += 1;
                log::error!("failed to start supervised agent binary: {err}");
                if spawn_failures >= MAX_SPAWN_FAILURES {
                    return RESTART;
                }
                if stop.wait_timeout(TRIAL_RETRY_DELAY) {
                    return ServiceExitCode::Ok;
                }
                continue;
            }
        };

        let mut child_stdin = child.stdin.take();
        let stopped_itself = loop {
            match child.try_wait() {
                Ok(Some(exit)) => {
                    log::info!("supervised agent child exited with {exit}");
                    break true;
                }
                Ok(None) => {}
                Err(err) => {
                    log::error!("failed to poll supervised agent child: {err}");
                    stop_child_gracefully(&mut child, child_stdin.take(), status);
                    break true;
                }
            }
            if stop.wait_timeout(CHILD_POLL_INTERVAL) {
                stop_child_gracefully(&mut child, child_stdin.take(), status);
                return ServiceExitCode::Ok;
            }
            if !is_settled && !has_open_update(layout) {
                log::info!("agent update ended; the service starts from the agent again");
                stop_child_gracefully(&mut child, child_stdin.take(), status);
                break false;
            }
        };
        if stopped_itself && stop.wait_timeout(TRIAL_RETRY_DELAY) {
            return ServiceExitCode::Ok;
        }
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

/// Starts the installed agent binary under the service's update supervisor.
///
/// The child logs through `LABTETHER_LOG_FILE` (with size rotation) rather than
/// holding an open stdio handle on `agent.log`, which would block log rotation on Windows.
/// The earlier program itself runs as the agent only when it cannot be put back. Without the
/// mark of the service it takes no updates then, and tells the Hub to run the installer.
#[cfg(target_os = "windows")]
#[allow(clippy::disallowed_methods)]
fn spawn_child(program: &Path, is_stuck: bool, log_path: &Path) -> std::io::Result<Child> {
    let mut cmd = Command::new(program);
    if is_stuck {
        cmd.env_remove(SERVICE_VARIABLE);
    } else {
        cmd.env(SERVICE_VARIABLE, WINDOWS_SERVICE_MARKER);
    }
    cmd.env(LOG_FILE_VAR, log_path)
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
