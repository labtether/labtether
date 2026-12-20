//! `package.action` and `packagepolicy` tests: package-name validation,
//! per-manager argument tables, FakeBin execution through the command rules,
//! output truncation, timeouts, and reboot-required detection.

use std::fs;
use std::path::Path;
use std::time::Duration;

use labtether_protocol::Message;
use serde_json::{Value, json};

use super::actions::{
    ACTION_TIMEOUT, ActionCommand, MAX_COMMAND_OUTPUT_BYTES, build_action_commands,
    detect_reboot_required_with, handle_with_reboot, truncate_command_output,
};
use super::policy::{MAX_PACKAGE_COUNT, MAX_PACKAGE_NAME_BYTES, normalize_and_validate};
use crate::tests::fakebin::{FakeBin, serial};

fn message(value: Value) -> Message {
    serde_json::from_value(value).unwrap()
}

fn reply(bin: &FakeBin, value: Value, timeout: Duration, reboot: bool) -> (String, Value) {
    let answer = handle_with_reboot(&message(value), &bin.policy(&[]), timeout, |_| reboot);
    assert_eq!(answer.r#type, "package.result");
    (answer.id.clone(), answer.decode().unwrap())
}

// Faults: valid ecosystem package tokens (scoped, versioned, arch-qualified)
// are rejected, duplicates are not removed in order, or unsafe tokens
// (options, control characters, path traversal, URLs, excessive count) pass.
#[test]
fn package_policy_matches_go_rules() {
    let input: Vec<String> = [
        " curl ",
        "curl",
        "@scope/package@1.2.3",
        "python@3.12",
        "homebrew/cask/google-chrome",
        "libssl3:amd64=3.0.2-0ubuntu1.18",
        "kernel-default=6.4.0-1.x86_64",
        "Microsoft.PowerShell",
        "pkg=2:1.0~rc1-1",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect();
    assert_eq!(
        normalize_and_validate(&input).unwrap(),
        [
            "curl",
            "@scope/package@1.2.3",
            "python@3.12",
            "homebrew/cask/google-chrome",
            "libssl3:amd64=3.0.2-0ubuntu1.18",
            "kernel-default=6.4.0-1.x86_64",
            "Microsoft.PowerShell",
            "pkg=2:1.0~rc1-1",
        ]
    );
    assert_eq!(normalize_and_validate(&[]).unwrap(), Vec::<String>::new());

    let overlong = "a".repeat(MAX_PACKAGE_NAME_BYTES + 1);
    for bad in [
        "",
        "   ",
        "-o",
        "--config",
        "bad\nname",
        "bad\0name",
        "bad\tname",
        "bad;name",
        "bad name",
        "https://example.invalid/pkg",
        "foo/../../bar",
        "C:/temp/pkg",
        overlong.as_str(),
    ] {
        assert!(
            normalize_and_validate(&[bad.to_owned()]).is_err(),
            "accepted unsafe package {bad:?}"
        );
    }

    let too_many = vec!["curl".to_owned(); MAX_PACKAGE_COUNT + 1];
    assert!(normalize_and_validate(&too_many).is_err());
}

// Faults: per-manager command tables diverge from Go (`apt-get update` prefix
// missing or added on remove, missing `--` option guards, wrong flags).
#[test]
fn action_command_tables_match_go() {
    let cmd = |program: &str, args: &[&str]| ActionCommand {
        program: program.to_owned(),
        args: args.iter().map(|s| (*s).to_owned()).collect(),
    };
    let pkgs = |items: &[&str]| -> Vec<String> { items.iter().map(|s| (*s).to_owned()).collect() };

    assert_eq!(
        build_action_commands("apt-get", "install", &pkgs(&["curl"])).unwrap(),
        [
            cmd("apt-get", &["update"]),
            cmd("apt-get", &["-y", "install", "--", "curl"])
        ]
    );
    assert_eq!(
        build_action_commands("apt-get", "upgrade", &[]).unwrap(),
        [
            cmd("apt-get", &["update"]),
            cmd("apt-get", &["-y", "upgrade"])
        ]
    );
    assert_eq!(
        build_action_commands("apt-get", "upgrade", &pkgs(&["curl"])).unwrap(),
        [
            cmd("apt-get", &["update"]),
            cmd(
                "apt-get",
                &["-y", "install", "--only-upgrade", "--", "curl"]
            )
        ]
    );
    assert_eq!(
        build_action_commands("apt-get", "remove", &pkgs(&["curl"])).unwrap(),
        [cmd("apt-get", &["-y", "remove", "--", "curl"])]
    );
    assert_eq!(
        build_action_commands("dnf", "install", &pkgs(&["curl"])).unwrap(),
        [cmd("dnf", &["-y", "install", "curl"])]
    );
    assert_eq!(
        build_action_commands("yum", "upgrade", &[]).unwrap(),
        [cmd("yum", &["-y", "upgrade"])]
    );
    assert_eq!(
        build_action_commands("zypper", "upgrade", &pkgs(&["curl"])).unwrap(),
        [cmd("zypper", &["--non-interactive", "update", "curl"])]
    );
    assert_eq!(
        build_action_commands("pacman", "upgrade", &[]).unwrap(),
        [cmd("pacman", &["--noconfirm", "-Syu"])]
    );
    assert_eq!(
        build_action_commands("pacman", "remove", &pkgs(&["curl"])).unwrap(),
        [cmd("pacman", &["--noconfirm", "-R", "--", "curl"])]
    );
    assert_eq!(
        build_action_commands("apk", "upgrade", &pkgs(&["curl"])).unwrap(),
        [cmd("apk", &["add", "--upgrade", "curl"])]
    );
    assert_eq!(
        build_action_commands("apk", "upgrade", &[]).unwrap(),
        [cmd("apk", &["upgrade"])]
    );
    assert!(build_action_commands("pkg", "install", &pkgs(&["curl"])).is_err());
}

// Faults: `package.action` fails to validate request IDs, action verbs, or
// required packages, or starts the package manager on rejected requests.
#[test]
fn invalid_action_requests_get_go_error_replies() {
    let _serial = serial();
    let bin = FakeBin::new();
    bin.program("apt-get", "exit 0");
    let cases = [
        (
            json!({"type": "package.action", "id": " a1 ", "data": 5}),
            "a1",
            "invalid package action request",
        ),
        (
            json!({"type": "package.action", "data": {}}),
            "",
            "invalid package action request id",
        ),
        (
            json!({"type": "package.action", "id": "a2", "data": {"request_id": "other", "action": "upgrade"}}),
            "a2",
            "package action request id mismatch",
        ),
        (
            json!({"type": "package.action", "id": "a3", "data": {"request_id": "a3", "action": "purge", "packages": ["curl"]}}),
            "a3",
            "invalid package action",
        ),
        (
            json!({"type": "package.action", "id": "a4", "data": {"request_id": "a4", "action": "install", "packages": []}}),
            "a4",
            "at least one package is required",
        ),
        (
            json!({"type": "package.action", "id": "a5", "data": {"request_id": "a5", "action": "install", "packages": ["-o"]}}),
            "a5",
            "package \"-o\" must not begin with a hyphen",
        ),
    ];
    for (req, want_id, want_err) in cases {
        let (id, data) = reply(&bin, req.clone(), ACTION_TIMEOUT, false);
        assert_eq!(id, want_id, "{req}");
        assert_eq!(data["ok"], false, "{req}");
        assert_eq!(data["error"], want_err, "{req}");
    }
    assert_eq!(bin.calls("apt-get"), None);
}

// Faults: `apt-get` install/update does not run `update` first, `"update"`
// alias is rejected, blocked manager starts anyway, large output is unbounded,
// or timeout does not return Go's error text.
#[test]
fn package_action_runs_through_policy_and_bounds_output() {
    let _serial = serial();
    let bin = FakeBin::new();
    bin.program("apt-get", "echo \"ran:$*\"");
    let (id, data) = reply(
        &bin,
        json!({"type": "package.action", "id": "u1", "data": {"request_id": "u1", "action": "update"}}),
        ACTION_TIMEOUT,
        true,
    );
    assert_eq!(id, "u1");
    assert_eq!(data["ok"], true);
    assert_eq!(data["reboot_required"], true);
    assert_eq!(data["output"], "ran:update\n\nran:-y upgrade");
    assert_eq!(bin.calls("apt-get").unwrap(), ["update", "-y upgrade"]);

    // Blocked manager never starts.
    let policy = bin.policy(&["apt-get"]);
    let blocked = handle_with_reboot(
        &message(
            json!({"type": "package.action", "id": "u2", "data": {"request_id": "u2", "action": "remove", "packages": ["curl"]}}),
        ),
        &policy,
        ACTION_TIMEOUT,
        |_| false,
    );
    let data: Value = blocked.decode().unwrap();
    assert_eq!(data["ok"], false);
    assert!(
        data["error"]
            .as_str()
            .unwrap()
            .contains("blocked by runtime policy")
    );
    assert_eq!(bin.calls("apt-get").unwrap().len(), 2);

    // Output > 64 KiB is truncated with Go's marker.
    let big = vec![b'x'; MAX_COMMAND_OUTPUT_BYTES + 100];
    let truncated = truncate_command_output(&big, MAX_COMMAND_OUTPUT_BYTES);
    assert!(truncated.ends_with("\n...output truncated"));
    assert!(truncated.len() <= MAX_COMMAND_OUTPUT_BYTES + "\n...output truncated".len());

    // Timeout returns Go's error message.
    let slow = FakeBin::new();
    slow.program("apt-get", "echo partial; exec /bin/sleep 5");
    let (_, data) = reply(
        &slow,
        json!({"type": "package.action", "id": "u3", "data": {"request_id": "u3", "action": "remove", "packages": ["curl"]}}),
        Duration::from_millis(250),
        false,
    );
    assert_eq!(data["ok"], false);
    assert_eq!(data["error"], "package action timed out");
}

// Faults: reboot-required file marker or `needs-restarting -r` exit code 1 is missed.
#[test]
fn reboot_required_detects_marker_and_needs_restarting() {
    let _serial = serial();
    let bin = FakeBin::new();
    let marker = bin.dir.join("reboot-required");
    assert!(!detect_reboot_required_with(
        &bin.policy(&[]),
        &[marker.as_path()]
    ));

    fs::write(&marker, "reboot\n").unwrap();
    assert!(detect_reboot_required_with(
        &bin.policy(&[]),
        &[marker.as_path()]
    ));
    fs::remove_file(&marker).unwrap();

    bin.program("needs-restarting", "exit 1");
    assert!(detect_reboot_required_with(
        &bin.policy(&[]),
        &[Path::new("/nonexistent/reboot-required")]
    ));
    assert_eq!(bin.calls("needs-restarting").unwrap(), ["-r"]);

    let clean = FakeBin::new();
    clean.program("needs-restarting", "exit 0");
    assert!(!detect_reboot_required_with(
        &clean.policy(&[]),
        &[Path::new("/nonexistent/reboot-required")]
    ));
}
