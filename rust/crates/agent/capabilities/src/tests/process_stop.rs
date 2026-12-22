//! Stopping a real process, by ID and name.

use std::io::{BufRead, BufReader};
use std::time::Duration;

use labtether_agent_platform::processes::process_name;
use labtether_agent_platform::procps::TextMode;
use labtether_agent_security::{RunRequest, Streaming};

use super::fakebin::{FakeBin, serial};
use crate::process_stop::{StopRequest, stop};

/// Starts `/bin/sleep` after `prepare` ran in the shell, and returns its ID.
fn sleeper(bin: &FakeBin, prepare: &str) -> (Streaming, i64) {
    bin.program("who", &format!("{prepare}\necho $$; exec /bin/sleep 30"));
    let policy = bin.policy(&[]);
    let request = RunRequest::new("who", Vec::<String>::new());
    let mut child = policy.start_streaming(&request).unwrap();
    let mut line = String::new();
    BufReader::new(child.take_stdout().unwrap())
        .read_line(&mut line)
        .unwrap();
    let pid = line.trim().parse().unwrap();
    // The shell prints its ID before it becomes `sleep`.
    for _ in 0..200 {
        if process_name(pid, TextMode::Plain).as_deref() == Some("sleep") {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    (child, pid)
}

fn ask(pid: i64, name: &str, force: bool) -> Result<(), String> {
    let request = StopRequest {
        pid,
        name: name.to_owned(),
        force,
    };
    stop(&request, TextMode::Plain, Duration::from_millis(400))
}

/// Risk: a list that is a minute old stops whatever has the ID now, the agent stops itself, or
/// the device's first process gets the signal.
#[test]
fn stops_only_the_process_that_was_named() {
    let _serial = serial();
    let bin = FakeBin::new();
    let (child, pid) = sleeper(&bin, "");
    let other = ask(pid, "postgres", true).unwrap_err();
    assert_eq!(other, format!("Process {pid} is sleep now"));
    assert_eq!(ask(pid, "sleep", false), Ok(()));
    let _ = child.wait();
    assert!(ask(pid, "sleep", false).is_err());

    assert!(ask(1, "systemd", true).is_err());
    let own = i64::from(std::process::id());
    let own_name = process_name(own, TextMode::Plain).unwrap();
    assert!(ask(own, &own_name, true).is_err());
}

/// Risk: "Stopped" is shown for a process that ignores the request and goes on.
#[test]
fn a_process_that_goes_on_is_not_reported_as_stopped() {
    let _serial = serial();
    let bin = FakeBin::new();
    let (child, pid) = sleeper(&bin, "trap '' TERM");
    assert!(ask(pid, "sleep", false).unwrap_err().contains("still runs"));
    assert_eq!(ask(pid, "sleep", true), Ok(()));
    let _ = child.wait();
}

/// Risk: a device whose owner forbade `kill` still offers to stop processes.
#[test]
fn the_command_rules_of_the_device_decide() {
    let bin = FakeBin::new();
    assert!(bin.policy(&[]).may_stop_processes());
    assert!(!bin.policy(&["kill"]).may_stop_processes());
}
