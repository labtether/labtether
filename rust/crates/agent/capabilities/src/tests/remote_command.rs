//! `command.request` tests: token checks, allowlist/safety refusals, real exit
//! codes (0, non-zero, omitted on timeout/signal/start failure), 64 KiB output
//! truncation, and bounded pipe drain when a descendant holds stdout.

use std::time::Duration;

use data_encoding::BASE64URL_NOPAD;
use labtether_agent_config::Secret;
use labtether_agent_core::RequestContext;
use labtether_protocol::Message;
use serde_json::{Value, json};

use super::fakebin::{FakeBin, serial};
use crate::device_command::{
    DEFAULT_COMMAND_TIMEOUT, MAX_COMMAND_OUTPUT_BYTES, MAX_REMOTE_COMMAND_TIMEOUT,
    remote_command_timeout,
};
use crate::remote_command::handle;

fn ctx(token: Option<&str>) -> RequestContext {
    RequestContext {
        asset_id: "nas01".into(),
        token: token.and_then(Secret::new),
        ..RequestContext::default()
    }
}

fn jwt(claims: &Value) -> String {
    let payload = BASE64URL_NOPAD.encode(claims.to_string().as_bytes());
    format!("eyJhbGciOiJub25lIn0.{payload}.c2ln")
}

fn cmd_msg(command: &str, timeout: i64) -> Message {
    serde_json::from_value(json!({
        "type": "command.request",
        "id": "envelope",
        "data": {
            "job_id": "job-1",
            "session_id": "sess-1",
            "command_id": "cmd-1",
            "command": command,
            "timeout": timeout
        }
    }))
    .unwrap()
}

// Fault: timeout bounds overflow or fail to apply 30 s default / 5 min max.
#[test]
fn timeout_bounds_match_go() {
    assert_eq!(remote_command_timeout(0), DEFAULT_COMMAND_TIMEOUT);
    assert_eq!(remote_command_timeout(-5), DEFAULT_COMMAND_TIMEOUT);
    assert_eq!(remote_command_timeout(2), Duration::from_secs(2));
    assert_eq!(remote_command_timeout(i64::MAX), MAX_REMOTE_COMMAND_TIMEOUT);
}

// Faults: unauthenticated or unauthorized token executes a command, or
// policy-blocked commands start anyway.
#[test]
fn command_request_enforces_token_and_policy_before_running() {
    let _serial = serial();
    let bin = FakeBin::new();
    bin.program("uptime", "echo 'up 1 day'");
    let policy = bin.policy(&[]);

    let no_token = handle(&cmd_msg("uptime", 5), &ctx(None), &policy).unwrap();
    assert_eq!(
        (no_token.r#type.as_str(), no_token.id.as_str()),
        ("command.result", "job-1")
    );
    let data: Value = no_token.decode().unwrap();
    assert_eq!(data["status"], "failed");
    assert_eq!(
        data["output"],
        "remote command execution requires an authenticated agent token"
    );
    assert_eq!(data.get("exit_code"), None);

    let denied_jwt = jwt(&json!({"capabilities": ["agent.inspect"]}));
    let denied = handle(&cmd_msg("uptime", 5), &ctx(Some(&denied_jwt)), &policy).unwrap();
    let data: Value = denied.decode().unwrap();
    assert_eq!(data["status"], "failed");
    assert_eq!(
        data["output"],
        "token does not include command execution capability"
    );

    let blocked = handle(&cmd_msg("rm -rf /", 5), &ctx(Some("atok_opaque")), &policy).unwrap();
    let data: Value = blocked.decode().unwrap();
    assert_eq!(data["status"], "failed");
    assert!(data["output"].as_str().unwrap().contains("blocked"));
    assert_eq!(bin.calls("uptime"), None);
}

// Faults: exit code 0 or non-zero is missing, Go error text leaks into output,
// timeout/signal/start failure includes exit_code, or large output is unbounded.
#[test]
fn command_request_reports_real_exit_codes_truncation_and_timeout() {
    let _serial = serial();
    let bin = FakeBin::new();
    bin.program("uptime", "echo 'up 2 days'");
    bin.program("uname", "echo 'missing: no such file' >&2; exit 2");
    bin.program("whoami", "exec /bin/sleep 5");
    bin.program(
        "df",
        "/usr/bin/head -c 131072 /dev/zero | /usr/bin/tr '\\0' 'x'",
    );
    let policy = bin.policy(&[]);
    let ok_ctx = ctx(Some("atok_opaque"));

    // Clean exit: status=succeeded, exit_code=0.
    let res = handle(&cmd_msg("uptime", 5), &ok_ctx, &policy).unwrap();
    let data: Value = res.decode().unwrap();
    assert_eq!(data["status"], "succeeded");
    assert_eq!(data["output"], "up 2 days");
    assert_eq!(data["exit_code"], 0);

    // Non-zero exit: status=failed, exit_code=2, output has no "exit status".
    let res = handle(&cmd_msg("uname", 5), &ok_ctx, &policy).unwrap();
    let data: Value = res.decode().unwrap();
    assert_eq!(data["status"], "failed");
    assert_eq!(data["output"], "missing: no such file");
    assert_eq!(data["exit_code"], 2);

    // Timeout: status=failed, no exit_code, note present.
    let res = handle(&cmd_msg("whoami", 1), &ok_ctx, &policy).unwrap();
    let data: Value = res.decode().unwrap();
    assert_eq!(data["status"], "failed");
    assert!(
        data["output"]
            .as_str()
            .unwrap()
            .contains("command timed out")
    );
    assert_eq!(data.get("exit_code"), None);

    // Start failure (missing allowlisted binary): status=failed, no exit_code.
    let res = handle(&cmd_msg("free", 5), &ok_ctx, &policy).unwrap();
    let data: Value = res.decode().unwrap();
    assert_eq!(data["status"], "failed");
    assert!(
        data["output"]
            .as_str()
            .unwrap()
            .contains("command could not start")
    );
    assert_eq!(data.get("exit_code"), None);

    // Output > 64 KiB is bounded and marked truncated.
    let res = handle(&cmd_msg("df", 5), &ok_ctx, &policy).unwrap();
    let data: Value = res.decode().unwrap();
    assert_eq!(data["status"], "succeeded");
    let out = data["output"].as_str().unwrap();
    assert!(out.ends_with("\n...output truncated"));
    assert_eq!(
        out.len(),
        MAX_COMMAND_OUTPUT_BYTES + "\n...output truncated".len()
    );
}
