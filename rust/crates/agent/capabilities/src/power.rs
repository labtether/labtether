//! Host power actions: `power.action`, ported from Go's
//! `internal/agentcore/power_handler.go` and `power_backend.go`.
//!
//! Only closed, fixed-table commands are ever executed (`/usr/bin/systemctl
//! reboot|poweroff --no-wall` on Linux), with a sanitized child environment
//! and an 8-second timeout. Concurrent requests are rejected immediately
//! with `code=busy`; token capability refusals are sent from `core`'s
//! dispatcher with `code=capability_denied`.
//!
//! Registered on Linux only when `/usr/bin/systemctl` is present on disk,
//! advertising `"power"` in heartbeat `capabilities` and
//! `power_actions=reboot,shutdown` in metadata.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use labtether_agent_config::Settings;
use labtether_agent_core::{Features, RequestContext};
use labtether_agent_security::CommandPolicy;
use labtether_protocol::{
    MSG_POWER_ACTION, MSG_POWER_RESULT, Message, PowerAction, PowerActionData, PowerResultCode,
    PowerResultData, PowerResultStatus,
};
use serde::Deserialize;

use crate::Commands;

/// Go's `powerExecutionTimeout`: 8 seconds.
pub(crate) const EXECUTION_TIMEOUT: Duration = Duration::from_secs(8);

/// The fixed Linux power executable path (Go's `powerCommandForPlatform`).
pub(crate) const LINUX_SYSTEMCTL_PATH: &str = "/usr/bin/systemctl";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PowerError {
    Unsupported,
    Timeout,
    Failed,
}

pub(crate) trait PowerBackend: Send + Sync {
    fn supported(&self, action: &PowerAction) -> bool;
    fn execute(&self, action: &PowerAction, timeout: Duration) -> Result<(), PowerError>;
}

/// Linux power backend running the closed table `systemctl reboot|poweroff --no-wall`.
pub(crate) struct LinuxPowerBackend {
    policy: Arc<CommandPolicy>,
    executable: PathBuf,
}

impl LinuxPowerBackend {
    pub(crate) fn new(policy: Arc<CommandPolicy>) -> Self {
        Self::with_executable(policy, PathBuf::from(LINUX_SYSTEMCTL_PATH))
    }

    pub(crate) fn with_executable(policy: Arc<CommandPolicy>, executable: PathBuf) -> Self {
        Self { policy, executable }
    }

    pub(crate) fn args_for(action: &PowerAction) -> Option<&'static [&'static str]> {
        if *action == PowerAction::REBOOT {
            Some(&["reboot", "--no-wall"])
        } else if *action == PowerAction::SHUTDOWN {
            Some(&["poweroff", "--no-wall"])
        } else {
            None
        }
    }
}

impl PowerBackend for LinuxPowerBackend {
    fn supported(&self, action: &PowerAction) -> bool {
        Self::args_for(action).is_some() && file_exists(&self.executable)
    }

    fn execute(&self, action: &PowerAction, timeout: Duration) -> Result<(), PowerError> {
        let args = Self::args_for(action).ok_or(PowerError::Unsupported)?;
        match self
            .policy
            .run_fixed_power_command(&self.executable, args, timeout)
        {
            Ok(finished) if finished.timed_out => Err(PowerError::Timeout),
            Ok(finished) if finished.status.success() => Ok(()),
            Ok(_) | Err(_) => Err(PowerError::Failed),
        }
    }
}

pub(crate) fn file_exists(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|meta| !meta.is_dir())
}

pub fn register(features: &mut Features, _settings: &Settings, commands: &Commands) {
    let backend = Arc::new(LinuxPowerBackend::new(Arc::clone(&commands.policy)));
    if !(backend.supported(&PowerAction::REBOOT) && backend.supported(&PowerAction::SHUTDOWN)) {
        return;
    }
    let busy = Arc::new(AtomicBool::new(false));
    features.on_message_with_context(MSG_POWER_ACTION, move |message, ctx| {
        handle_with_busy(message, ctx, backend.as_ref(), &busy, EXECUTION_TIMEOUT)
    });
    features.advertise("power_actions", "reboot,shutdown");
}

struct BusyGuard<'a>(&'a AtomicBool);

impl Drop for BusyGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

/// Serializes host power transitions so concurrent requests receive `code=busy`.
pub(crate) fn handle_with_busy(
    message: &Message,
    ctx: &RequestContext,
    backend: &dyn PowerBackend,
    busy: &AtomicBool,
    timeout: Duration,
) -> Option<Message> {
    if busy.swap(true, Ordering::AcqRel) {
        return rejection_for_message(
            message,
            &ctx.asset_id,
            PowerResultCode::BUSY,
            "another power action is already in progress",
        );
    }
    let _guard = BusyGuard(busy);
    handle(message, ctx, backend, timeout)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StrictPowerAction {
    #[serde(default)]
    request_id: String,
    #[serde(default)]
    asset_id: String,
    #[serde(default)]
    action: PowerAction,
}

fn decode_strict(message: &Message) -> Result<PowerActionData, String> {
    let raw = message.data.as_deref().ok_or("missing payload")?;
    let strict: StrictPowerAction = serde_json::from_str(raw.get()).map_err(|e| e.to_string())?;
    Ok(PowerActionData {
        request_id: strict.request_id,
        asset_id: strict.asset_id,
        action: strict.action,
    })
}

fn build_result(result: PowerResultData) -> Option<Message> {
    match Message::with_data(MSG_POWER_RESULT, &result.request_id, &result) {
        Ok(msg) => Some(msg),
        Err(error) => {
            log::warn!("power: failed to marshal power.result: {error}");
            None
        }
    }
}

pub(crate) fn rejection_for_message(
    message: &Message,
    asset_id: &str,
    code: PowerResultCode,
    reason: &str,
) -> Option<Message> {
    let request_id = message.id.trim();
    if request_id.is_empty() || request_id.len() > 128 {
        return None;
    }
    let candidate: PowerActionData = message.decode().ok()?;
    if !candidate.action.is_valid() {
        return None;
    }
    build_result(PowerResultData {
        request_id: request_id.to_owned(),
        asset_id: asset_id.to_owned(),
        action: candidate.action,
        status: PowerResultStatus::REJECTED,
        code,
        message: reason.to_owned(),
    })
}

/// Go's `handlePowerActionWithTimeout`.
pub(crate) fn handle(
    message: &Message,
    ctx: &RequestContext,
    backend: &dyn PowerBackend,
    timeout: Duration,
) -> Option<Message> {
    let timeout = if timeout.is_zero() {
        EXECUTION_TIMEOUT
    } else {
        timeout
    };
    let request_id = message.id.trim();
    if request_id.is_empty() || request_id.len() > 128 {
        return None;
    }

    // Permissive decode first so a syntactically correlated request with an
    // unknown field receives an explicit rejection, then strict decode.
    let candidate: PowerActionData = message.decode().ok()?;
    if !candidate.action.is_valid() {
        return None;
    }

    let action = match decode_strict(message) {
        Ok(action) => action,
        Err(_) => {
            return build_result(PowerResultData {
                request_id: request_id.to_owned(),
                asset_id: ctx.asset_id.clone(),
                action: candidate.action,
                status: PowerResultStatus::REJECTED,
                code: PowerResultCode::INVALID_REQUEST,
                message: "invalid power action request".to_owned(),
            });
        }
    };
    if action.request_id != request_id {
        return build_result(PowerResultData {
            request_id: request_id.to_owned(),
            asset_id: ctx.asset_id.clone(),
            action: action.action,
            status: PowerResultStatus::REJECTED,
            code: PowerResultCode::INVALID_REQUEST,
            message: "power request correlation failed".to_owned(),
        });
    }
    if action.validate().is_err() {
        return build_result(PowerResultData {
            request_id: request_id.to_owned(),
            asset_id: ctx.asset_id.clone(),
            action: action.action,
            status: PowerResultStatus::REJECTED,
            code: PowerResultCode::INVALID_REQUEST,
            message: "invalid power action request".to_owned(),
        });
    }

    let asset_id = ctx.asset_id.trim();
    if asset_id.is_empty() || action.asset_id != asset_id {
        return build_result(PowerResultData {
            request_id: request_id.to_owned(),
            asset_id: asset_id.to_owned(),
            action: action.action,
            status: PowerResultStatus::REJECTED,
            code: PowerResultCode::ASSET_MISMATCH,
            message: "power action target does not match this agent".to_owned(),
        });
    }
    if !backend.supported(&action.action) {
        return build_result(PowerResultData {
            request_id: request_id.to_owned(),
            asset_id: asset_id.to_owned(),
            action: action.action,
            status: PowerResultStatus::UNSUPPORTED,
            code: PowerResultCode::UNSUPPORTED_PLATFORM,
            message: "power actions are not supported on this platform".to_owned(),
        });
    }

    match backend.execute(&action.action, timeout) {
        Ok(()) => build_result(PowerResultData {
            request_id: request_id.to_owned(),
            asset_id: asset_id.to_owned(),
            action: action.action,
            status: PowerResultStatus::ACCEPTED,
            code: PowerResultCode::default(),
            message: "operating system accepted power action".to_owned(),
        }),
        Err(PowerError::Unsupported) => build_result(PowerResultData {
            request_id: request_id.to_owned(),
            asset_id: asset_id.to_owned(),
            action: action.action,
            status: PowerResultStatus::UNSUPPORTED,
            code: PowerResultCode::UNSUPPORTED_PLATFORM,
            message: "power actions are not supported on this platform".to_owned(),
        }),
        Err(PowerError::Timeout) => build_result(PowerResultData {
            request_id: request_id.to_owned(),
            asset_id: asset_id.to_owned(),
            action: action.action,
            status: PowerResultStatus::FAILED,
            code: PowerResultCode::EXECUTION_TIMEOUT,
            message: "operating system power request timed out".to_owned(),
        }),
        Err(PowerError::Failed) => build_result(PowerResultData {
            request_id: request_id.to_owned(),
            asset_id: asset_id.to_owned(),
            action: action.action,
            status: PowerResultStatus::FAILED,
            code: PowerResultCode::EXECUTION_FAILED,
            message: "operating system did not accept the power request".to_owned(),
        }),
    }
}
