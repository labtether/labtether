//! `process.kill` tests: PID <= 1 refusal, signal allowlist, envelope ID
//! correlation, and real Linux signal delivery to a test child process.

use labtether_agent_platform::process as sys_process;
use labtether_agent_security::RunRequest;
use labtether_protocol::Message;
use serde_json::{Value, json};

use super::fakebin::{FakeBin, serial};
use crate::processes::handle_kill;

fn msg(value: Value) -> Message {
    serde_json::from_value(value).unwrap()
}

// Faults: PID <= 1 is signaled instead of refused, unsupported signals pass,
// bad payloads get replies, or the reply omits the envelope ID.
#[test]
fn process_kill_validates_pid_signal_and_envelope_id() {
    for pid in [-5, 0, 1] {
        let mut called = false;
        let reply = handle_kill(
            &msg(json!({"type": "process.kill", "id": "k1", "data": {"pid": pid, "signal": "SIGTERM"}})),
            |_, _| {
                called = true;
                Ok(())
            },
        )
        .unwrap();
        assert!(!called, "signaled forbidden pid {pid}");
        assert_eq!(
            (reply.r#type.as_str(), reply.id.as_str()),
            ("process.kill_result", "k1")
        );
        let data: Value = reply.decode().unwrap();
        assert_eq!(
            data,
            json!({"pid": pid, "success": false, "error": "refusing to signal PID <= 1"})
        );
    }

    let reply = handle_kill(
        &msg(
            json!({"type": "process.kill", "id": "k2", "data": {"pid": 4242, "signal": "SIGUSR1"}}),
        ),
        sys_process::kill_process,
    )
    .unwrap();
    let data: Value = reply.decode().unwrap();
    assert_eq!(data["success"], false);
    assert_eq!(data["error"], r#"unsupported signal: "SIGUSR1""#);

    let reply = handle_kill(
        &msg(json!({"type": "process.kill", "id": "k3", "data": {"pid": 4242, "signal": ""}})),
        |pid, signal| {
            assert_eq!((pid, signal), (4242, ""));
            Ok(())
        },
    )
    .unwrap();
    assert_eq!(
        reply.decode::<Value>().unwrap(),
        json!({"pid": 4242, "success": true})
    );

    assert!(
        handle_kill(
            &msg(json!({"type": "process.kill", "id": "k4", "data": {"pid": "bad"}})),
            |_, _| Ok(()),
        )
        .is_none()
    );
}

// Fault: `kill_process` does not deliver SIGTERM to a real Linux process or
// reports success for a missing PID.
#[test]
fn process_kill_delivers_real_signal_and_reports_missing_pid() {
    let _serial = serial();
    let bin = FakeBin::new();
    // Spawn a real child that prints its own PID and sleeps.
    bin.program("who", "echo $$; exec /bin/sleep 30");
    let policy = bin.policy(&[]);
    let mut streaming = policy
        .start_streaming(&RunRequest::new("who", Vec::<String>::new()))
        .unwrap();
    let stdout = streaming.take_stdout().unwrap();
    let mut line = String::new();
    std::io::BufRead::read_line(&mut std::io::BufReader::new(stdout), &mut line).unwrap();
    let pid: i64 = line.trim().parse().unwrap();

    let reply = handle_kill(
        &msg(json!({"type": "process.kill", "id": "k-real", "data": {"pid": pid, "signal": "SIGTERM"}})),
        sys_process::kill_process,
    )
    .unwrap();
    let data: Value = reply.decode().unwrap();
    assert_eq!(data, json!({"pid": pid, "success": true}));
    let _ = streaming.wait();

    // After reaping, the same PID (or a nonexistent high PID) returns an error.
    let err = sys_process::kill_process(i64::from(i32::MAX), "SIGTERM").unwrap_err();
    assert!(err.contains("kill pid"), "{err}");
    assert!(err.contains("terminated"), "{err}");
}
