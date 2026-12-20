//! Tests for runtime settings apply, state reporting, env-pinning, live
//! updates, redaction, and systemd restart guards.

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use labtether_agent_config::agent_settings::{
    KEY_ALLOW_REMOTE_OVERRIDES, KEY_COLLECT_INTERVAL_SEC, KEY_DOCKER_ENABLED, KEY_DOCKER_ENDPOINT,
    KEY_FILES_ROOT_MODE, KEY_HEARTBEAT_INTERVAL_SEC, KEY_LOG_LEVEL, KEY_WEBRTC_TURN_PASS,
};
use labtether_agent_config::{Environment, HostFacts, Settings, load, settings_file};
use labtether_agent_core::outbox::SendError;
use labtether_agent_core::{IntervalControl, ReplySink, RequestContext};
use labtether_protocol::{
    AgentSettingsAppliedData, AgentSettingsApplyData, AgentSettingsStateData,
    MSG_AGENT_SETTINGS_APPLIED, MSG_AGENT_SETTINGS_APPLY, MSG_AGENT_SETTINGS_STATE, Message,
};

use super::SettingsRuntime;
use super::restart::{
    parse_rfc3339_epoch, restart_record_path, restarted_for_same_settings,
    systemd_service_from_cgroup,
};
use crate::files::FileManager;

#[derive(Clone)]
struct RecordingSink {
    sent: Arc<Mutex<Vec<Message>>>,
}

impl RecordingSink {
    fn new() -> Self {
        Self {
            sent: Arc::new(Mutex::new(Vec::new())),
        }
    }

    fn take(&self) -> Vec<Message> {
        std::mem::take(&mut *self.sent.lock().unwrap())
    }
}

impl ReplySink for RecordingSink {
    fn send(&self, message: &Message) -> Result<(), SendError> {
        self.sent.lock().unwrap().push(message.clone());
        Ok(())
    }

    fn try_send(&self, message: &Message) -> Result<(), SendError> {
        self.send(message)
    }

    fn is_closed(&self) -> bool {
        false
    }

    fn to_arc(&self) -> Arc<dyn ReplySink> {
        Arc::new(self.clone())
    }
}

struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("lt-settings-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn make_settings(dir: &TempDir, extra: &[(&str, &str)]) -> Settings {
    let mut pairs = vec![
        (
            "LABTETHER_TOKEN_FILE".to_owned(),
            dir.0.join("agent-token").display().to_string(),
        ),
        (
            "LABTETHER_AGENT_SETTINGS_FILE".to_owned(),
            dir.0.join("agent-config.json").display().to_string(),
        ),
    ];
    pairs.extend(
        extra
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned())),
    );
    let env = Environment::from_pairs(pairs);
    let host = HostFacts {
        hostname: "nas01".into(),
        version: "2.0.0".into(),
    };
    load(&env, &host).unwrap().settings
}

fn apply_msg(req_id: &str, rev: &str, expected_fp: &str, values: &[(&str, &str)]) -> Message {
    let payload = AgentSettingsApplyData {
        request_id: req_id.to_owned(),
        revision: rev.to_owned(),
        expected_fingerprint: expected_fp.to_owned(),
        values: values
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect(),
    };
    Message::with_data(MSG_AGENT_SETTINGS_APPLY, req_id, &payload).unwrap()
}

// Risk: live settings fail to update IntervalControl or FileManager, fail to
// persist to agent-config.json, or leak webrtc_turn_pass in Hub replies.
#[test]
fn apply_live_settings_persists_updates_runtime_and_redacts_secrets() {
    let dir = TempDir::new("live");
    let settings = make_settings(&dir, &[]);
    let intervals = Arc::new(IntervalControl::new(&settings));
    let files = FileManager::new(&settings.files_root_mode, Some(settings.state_dir()));
    let rt = SettingsRuntime::new(&settings, Some(files.clone()), None, Duration::ZERO);
    let sink = RecordingSink::new();
    let ctx = RequestContext {
        asset_id: "nas01".into(),
        token: None,
        fingerprint: "LT-AAAA-BBBB".into(),
        intervals: Some(Arc::clone(&intervals)),
    };

    let msg = apply_msg(
        "req-1",
        "rev-1",
        "lt-aaaa-bbbb",
        &[
            (KEY_COLLECT_INTERVAL_SEC, "15"),
            (KEY_HEARTBEAT_INTERVAL_SEC, "45"),
            (KEY_FILES_ROOT_MODE, "full"),
            (KEY_WEBRTC_TURN_PASS, "super-secret"),
            (KEY_LOG_LEVEL, "warn"),
        ],
    );
    rt.handle_apply(&msg, &ctx, &sink);

    let sent = sink.take();
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[0].r#type, MSG_AGENT_SETTINGS_APPLIED);
    assert_eq!(sent[1].r#type, MSG_AGENT_SETTINGS_STATE);

    let applied: AgentSettingsAppliedData = sent[0].decode().unwrap();
    assert!(applied.applied, "error: {}", applied.error);
    assert!(!applied.restart_required);
    assert_eq!(applied.fingerprint, "LT-AAAA-BBBB");
    assert_eq!(
        applied
            .applied_values
            .get(KEY_COLLECT_INTERVAL_SEC)
            .map(String::as_str),
        Some("15")
    );
    assert!(!applied.applied_values.contains_key(KEY_WEBRTC_TURN_PASS));

    let state: AgentSettingsStateData = sent[1].decode().unwrap();
    assert_eq!(state.revision, "rev-1");
    assert_eq!(
        state
            .values
            .get(KEY_COLLECT_INTERVAL_SEC)
            .map(String::as_str),
        Some("15")
    );
    assert_eq!(
        state
            .values
            .get(KEY_HEARTBEAT_INTERVAL_SEC)
            .map(String::as_str),
        Some("45")
    );
    assert_eq!(
        state.values.get(KEY_FILES_ROOT_MODE).map(String::as_str),
        Some("full")
    );
    assert!(!state.values.contains_key(KEY_WEBRTC_TURN_PASS));
    assert!(state.allow_remote_overrides);

    assert_eq!(intervals.effective_collect_sec(), 15);
    assert_eq!(intervals.effective_heartbeat_sec(), 45);
    assert_eq!(files.root_mode(), "full");

    let saved = settings_file::load_raw_map(&settings.settings_file).unwrap();
    assert_eq!(
        saved.get(KEY_WEBRTC_TURN_PASS).map(String::as_str),
        Some("super-secret")
    );
    assert_eq!(
        saved.get(KEY_FILES_ROOT_MODE).map(String::as_str),
        Some("full")
    );
}

// Risk: remote overrides disabled, fingerprint mismatch, local-only keys, or
// env-pinned keys bypass protection.
#[test]
fn guards_reject_blocked_or_mismatched_and_skip_env_pins() {
    let dir = TempDir::new("guards");
    let disabled = make_settings(&dir, &[("LABTETHER_ALLOW_REMOTE_OVERRIDES", "false")]);
    let rt = SettingsRuntime::new(&disabled, None, None, Duration::ZERO);
    let sink = RecordingSink::new();
    let ctx = RequestContext {
        fingerprint: "LT-1111".into(),
        ..RequestContext::default()
    };
    rt.handle_apply(
        &apply_msg("r1", "v1", "", &[(KEY_LOG_LEVEL, "debug")]),
        &ctx,
        &sink,
    );
    let sent = sink.take();
    let applied: AgentSettingsAppliedData = sent[0].decode().unwrap();
    assert!(!applied.applied);
    assert!(applied.error.contains("remote overrides are disabled"));

    let pinned_cfg = make_settings(&dir, &[("LABTETHER_DOCKER_SOCKET", "/run/pinned.sock")]);
    let rt2 = SettingsRuntime::new(&pinned_cfg, None, None, Duration::ZERO);
    rt2.handle_apply(
        &apply_msg("r2", "v2", "LT-WRONG", &[(KEY_LOG_LEVEL, "debug")]),
        &ctx,
        &sink,
    );
    let applied: AgentSettingsAppliedData = sink.take()[0].decode().unwrap();
    assert!(!applied.applied);
    assert!(applied.error.contains("fingerprint mismatch"));

    rt2.handle_apply(
        &apply_msg(
            "r3",
            "v3",
            "LT-1111",
            &[(KEY_ALLOW_REMOTE_OVERRIDES, "false")],
        ),
        &ctx,
        &sink,
    );
    let applied: AgentSettingsAppliedData = sink.take()[0].decode().unwrap();
    assert!(!applied.applied);
    assert!(applied.error.contains("local-only"));

    rt2.handle_apply(
        &apply_msg(
            "r4",
            "v4",
            "LT-1111",
            &[
                (KEY_DOCKER_ENDPOINT, "/run/other.sock"),
                (KEY_LOG_LEVEL, "debug"),
            ],
        ),
        &ctx,
        &sink,
    );
    let sent = sink.take();
    let applied: AgentSettingsAppliedData = sent[0].decode().unwrap();
    assert!(applied.applied);
    assert!(!applied.restart_required);
    assert!(!applied.applied_values.contains_key(KEY_DOCKER_ENDPOINT));
    assert_eq!(
        applied
            .applied_values
            .get(KEY_LOG_LEVEL)
            .map(String::as_str),
        Some("debug")
    );
}

// Risk: restart-only settings report saved value prematurely, trigger a
// restart loop for identical values, or fail to clear restart_required when
// reverted back to the running value.
#[test]
fn restart_only_settings_report_running_trigger_once_and_clear_on_revert() {
    let dir = TempDir::new("restart");
    let settings = make_settings(&dir, &[]);
    let restarts = Arc::new(AtomicUsize::new(0));
    let restarts_clone = Arc::clone(&restarts);
    let restart_fn = Arc::new(move || {
        restarts_clone.fetch_add(1, Ordering::SeqCst);
        Ok(())
    });
    let rt = SettingsRuntime::new(&settings, None, Some(restart_fn), Duration::ZERO);
    let sink = RecordingSink::new();
    let ctx = RequestContext {
        fingerprint: "LT-2222".into(),
        ..RequestContext::default()
    };

    rt.handle_apply(
        &apply_msg("r1", "v1", "LT-2222", &[(KEY_DOCKER_ENABLED, "false")]),
        &ctx,
        &sink,
    );
    let sent = sink.take();
    let applied: AgentSettingsAppliedData = sent[0].decode().unwrap();
    assert!(applied.applied);
    assert!(applied.restart_required);
    let state: AgentSettingsStateData = sent[1].decode().unwrap();
    // Still running with startup value ("auto") until restart completes.
    assert_eq!(
        state.values.get(KEY_DOCKER_ENABLED).map(String::as_str),
        Some("auto")
    );

    // Wait briefly for detached zero-delay restart thread.
    for _ in 0..50 {
        if restarts.load(Ordering::SeqCst) == 1 {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(restarts.load(Ordering::SeqCst), 1);

    // Pushing the exact same value again hits the 10-min restart guard.
    let pending = BTreeMap::from([(KEY_DOCKER_ENABLED.to_owned(), "false".to_owned())]);
    assert!(restarted_for_same_settings(
        &restart_record_path(&settings.settings_file),
        &pending,
        SystemTime::now()
    ));
    rt.handle_apply(
        &apply_msg("r2", "v2", "LT-2222", &[(KEY_DOCKER_ENABLED, "false")]),
        &ctx,
        &sink,
    );
    let _ = sink.take();
    std::thread::sleep(Duration::from_millis(40));
    assert_eq!(restarts.load(Ordering::SeqCst), 1);

    // Reverting back to the running value clears restart_required.
    rt.handle_apply(
        &apply_msg("r3", "v3", "LT-2222", &[(KEY_DOCKER_ENABLED, "auto")]),
        &ctx,
        &sink,
    );
    let applied: AgentSettingsAppliedData = sink.take()[0].decode().unwrap();
    assert!(applied.applied);
    assert!(!applied.restart_required);
}

// Risk: systemd cgroup parser confuses scopes or user@.service with agent
// service units, or fails to parse Go-written RFC3339 timestamps.
#[test]
fn cgroup_and_rfc3339_parsers_match_go() {
    assert_eq!(
        systemd_service_from_cgroup("0::/system.slice/labtether-agent.service\n"),
        Some(("labtether-agent.service".to_owned(), false))
    );
    assert_eq!(
        systemd_service_from_cgroup(
            "0::/user.slice/user-1000.slice/user@1000.service/app.slice/labtether-agent.service\n"
        ),
        Some(("labtether-agent.service".to_owned(), true))
    );
    assert_eq!(
        systemd_service_from_cgroup("0::/user.slice/user-1000.slice/user@1000.service\n"),
        None
    );
    assert_eq!(
        systemd_service_from_cgroup("0::/user.slice/user-1000.slice/session-2.scope\n"),
        None
    );
    assert_eq!(
        systemd_service_from_cgroup("1:name=systemd:/system.slice/labtether-agent.service\n"),
        Some(("labtether-agent.service".to_owned(), false))
    );
    assert_eq!(parse_rfc3339_epoch("1970-01-01T00:00:00Z"), Some(0));
    assert_eq!(
        parse_rfc3339_epoch("2026-12-12T12:00:00.123456789Z"),
        parse_rfc3339_epoch("2026-12-12T13:00:00+01:00")
    );
}
