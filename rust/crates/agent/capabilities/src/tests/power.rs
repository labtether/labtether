//! `power.action` tests: strict unknown-field rejection, request/asset
//! correlation, busy rejection, unsupported/timeout/failure mapping, and
//! `LinuxPowerBackend` running fixed args with sanitized env even when
//! `systemctl` is blocked by the exec policy.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use labtether_agent_core::RequestContext;
use labtether_protocol::{Message, PowerAction};
use serde_json::{Value, json};

use super::fakebin::{FakeBin, serial};
use crate::power::{LinuxPowerBackend, PowerBackend, PowerError, handle, handle_with_busy};

struct FakeBackend {
    supported: bool,
    outcome: Result<(), PowerError>,
    calls: Mutex<Vec<PowerAction>>,
}

impl FakeBackend {
    fn new(supported: bool, outcome: Result<(), PowerError>) -> Self {
        Self {
            supported,
            outcome,
            calls: Mutex::new(Vec::new()),
        }
    }
}

impl PowerBackend for FakeBackend {
    fn supported(&self, _action: &PowerAction) -> bool {
        self.supported
    }

    fn execute(&self, action: &PowerAction, _timeout: Duration) -> Result<(), PowerError> {
        self.calls.lock().unwrap().push(action.clone());
        self.outcome
    }
}

fn valid_msg(asset_id: &str, action: &str) -> Message {
    serde_json::from_value(json!({
        "type": "power.action",
        "id": "power-1",
        "data": {"request_id": "power-1", "asset_id": asset_id, "action": action}
    }))
    .unwrap()
}

fn ctx(asset_id: &str) -> RequestContext {
    RequestContext {
        asset_id: asset_id.to_owned(),
        ..RequestContext::default()
    }
}

// Fault: an accepted power action does not invoke the backend or returns a
// code on an accepted result.
#[test]
fn power_action_accepted_invokes_backend() {
    let backend = FakeBackend::new(true, Ok(()));
    let reply = handle(
        &valid_msg("node-1", "reboot"),
        &ctx("node-1"),
        &backend,
        Duration::from_secs(1),
    )
    .unwrap();
    assert_eq!(
        (reply.r#type.as_str(), reply.id.as_str()),
        ("power.result", "power-1")
    );
    let data: Value = reply.decode().unwrap();
    assert_eq!(data["status"], "accepted");
    assert_eq!(data.get("code"), None);
    assert_eq!(data["action"], "reboot");
    assert_eq!(data["asset_id"], "node-1");
    assert_eq!(*backend.calls.lock().unwrap(), [PowerAction::REBOOT]);
}

// Faults: unknown fields, request_id mismatch, or asset_id mismatch reach the
// backend instead of returning an explicit rejection.
#[test]
fn power_action_rejects_invalid_and_mismatched_requests_before_backend() {
    let cases = [
        ("node-2", valid_msg("node-1", "shutdown"), "asset_mismatch"),
        (
            "node-1",
            serde_json::from_value(json!({
                "type": "power.action",
                "id": "power-other",
                "data": {"request_id": "power-1", "asset_id": "node-1", "action": "reboot"}
            }))
            .unwrap(),
            "invalid_request",
        ),
        (
            "node-1",
            serde_json::from_value(json!({
                "type": "power.action",
                "id": "power-1",
                "data": {"request_id": "power-1", "asset_id": "node-1", "action": "reboot", "command": "rm -rf /"}
            }))
            .unwrap(),
            "invalid_request",
        ),
    ];
    for (agent_asset, message, want_code) in cases {
        let backend = FakeBackend::new(true, Ok(()));
        let reply = handle(
            &message,
            &ctx(agent_asset),
            &backend,
            Duration::from_secs(1),
        )
        .unwrap();
        let data: Value = reply.decode().unwrap();
        assert_eq!(data["status"], "rejected");
        assert_eq!(data["code"], want_code);
        assert!(backend.calls.lock().unwrap().is_empty());
    }
    // Missing or invalid action gets no reply (same as Go).
    let backend = FakeBackend::new(true, Ok(()));
    let invalid_action: Message = serde_json::from_value(json!({
        "type": "power.action",
        "id": "power-1",
        "data": {"request_id": "power-1", "asset_id": "node-1", "action": "hibernate"}
    }))
    .unwrap();
    assert!(
        handle(
            &invalid_action,
            &ctx("node-1"),
            &backend,
            Duration::from_secs(1)
        )
        .is_none()
    );
}

// Faults: unsupported, failed, timed-out, or concurrent busy requests return
// the wrong status or error code.
#[test]
fn power_action_maps_unsupported_failure_timeout_and_busy() {
    for (supported, outcome, want_status, want_code) in [
        (false, Ok(()), "unsupported", "unsupported_platform"),
        (true, Err(PowerError::Failed), "failed", "execution_failed"),
        (
            true,
            Err(PowerError::Timeout),
            "failed",
            "execution_timeout",
        ),
    ] {
        let backend = FakeBackend::new(supported, outcome);
        let reply = handle(
            &valid_msg("node-1", "shutdown"),
            &ctx("node-1"),
            &backend,
            Duration::from_secs(1),
        )
        .unwrap();
        let data: Value = reply.decode().unwrap();
        assert_eq!(data["status"], want_status);
        assert_eq!(data["code"], want_code);
    }

    let busy = AtomicBool::new(true);
    let backend = FakeBackend::new(true, Ok(()));
    let reply = handle_with_busy(
        &valid_msg("node-1", "reboot"),
        &ctx("node-1"),
        &backend,
        &busy,
        Duration::from_secs(1),
    )
    .unwrap();
    let data: Value = reply.decode().unwrap();
    assert_eq!(data["status"], "rejected");
    assert_eq!(data["code"], "busy");
    assert!(
        busy.load(Ordering::Acquire),
        "busy flag cleared by rejected call"
    );
    assert!(backend.calls.lock().unwrap().is_empty());
}

// Faults: `LinuxPowerBackend` passes wrong args, leaks agent secrets into
// child env, is broken by a custom exec blocklist excluding `systemctl`, or
// fails to map non-zero exit / timeout.
#[test]
fn linux_power_backend_uses_fixed_args_sanitized_env_and_bypasses_exec_blocklist() {
    let _serial = serial();
    let bin = FakeBin::new();
    bin.program("systemctl", "exit 0");
    // Block `systemctl` in exec policy: power must still succeed (Go parity).
    let policy = Arc::new(bin.policy(&["systemctl"]));
    let backend = LinuxPowerBackend::with_executable(policy, bin.dir.join("systemctl"));
    assert!(backend.supported(&PowerAction::REBOOT));
    assert!(backend.supported(&PowerAction::SHUTDOWN));

    backend
        .execute(&PowerAction::REBOOT, Duration::from_secs(2))
        .unwrap();
    backend
        .execute(&PowerAction::SHUTDOWN, Duration::from_secs(2))
        .unwrap();
    assert_eq!(
        bin.calls("systemctl").unwrap(),
        ["reboot --no-wall", "poweroff --no-wall"]
    );
    let env = bin.env("systemctl");
    assert!(!env.iter().any(|v| v.starts_with("LABTETHER_SECRET")));

    let failing = FakeBin::new();
    failing.program("systemctl", "exit 1");
    let backend = LinuxPowerBackend::with_executable(
        Arc::new(failing.policy(&[])),
        failing.dir.join("systemctl"),
    );
    assert_eq!(
        backend.execute(&PowerAction::REBOOT, Duration::from_secs(2)),
        Err(PowerError::Failed)
    );

    // Risk: the Hub reports a failure for a device that is restarting.
    let going_down = FakeBin::new();
    going_down.program("systemctl", "kill -TERM $$");
    let backend = LinuxPowerBackend::with_executable(
        Arc::new(going_down.policy(&[])),
        going_down.dir.join("systemctl"),
    );
    assert_eq!(
        backend.execute(&PowerAction::REBOOT, Duration::from_secs(2)),
        Ok(())
    );

    let slow = FakeBin::new();
    slow.program("systemctl", "exec /bin/sleep 5");
    let backend =
        LinuxPowerBackend::with_executable(Arc::new(slow.policy(&[])), slow.dir.join("systemctl"));
    assert_eq!(
        backend.execute(&PowerAction::SHUTDOWN, Duration::from_millis(200)),
        Err(PowerError::Timeout)
    );
}
