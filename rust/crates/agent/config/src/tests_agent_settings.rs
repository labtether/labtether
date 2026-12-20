//! Tests for the 31-setting catalog, validation/normalization, env-pinning,
//! WebRTC config loading, and `agent-config.json` round-trip.

use std::collections::BTreeMap;
use std::fs;

use crate::agent_settings::{
    KEY_ALLOW_REMOTE_OVERRIDES, KEY_CAPTURE_FPS, KEY_COLLECT_INTERVAL_SEC, KEY_DOCKER_ENABLED,
    KEY_DOCKER_ENDPOINT, KEY_HEARTBEAT_INTERVAL_SEC, KEY_LOG_LEVEL, KEY_SERVICES_LAN_SCAN_CIDRS,
    KEY_SERVICES_PORT_SCAN_ENABLED, KEY_SERVICES_PORT_SCAN_PORTS, KEY_TLS_CA_FILE,
    KEY_WEBRTC_TURN_PASS, definitions, env_pinned_settings, normalize_value,
    normalize_value_with_outbound, redact_sensitive, values_from_settings,
};
use crate::{Environment, HostFacts, load, settings_file};

fn host() -> HostFacts {
    HostFacts {
        hostname: "nas01".into(),
        version: "2.0.0".into(),
    }
}

// Risk: missing or drifted setting definitions break Hub/CLI settings sync.
#[test]
fn catalog_has_all_31_definitions_and_normalizes_values() {
    assert_eq!(definitions().len(), 31);
    assert_eq!(
        normalize_value(KEY_COLLECT_INTERVAL_SEC, " 15 ").unwrap(),
        "15"
    );
    assert!(normalize_value(KEY_COLLECT_INTERVAL_SEC, "1").is_err());
    assert!(normalize_value(KEY_COLLECT_INTERVAL_SEC, "301").is_err());
    assert_eq!(normalize_value(KEY_LOG_LEVEL, "WARN").unwrap(), "warn");
    assert!(normalize_value(KEY_LOG_LEVEL, "trace").is_err());
    assert_eq!(
        normalize_value(KEY_SERVICES_PORT_SCAN_PORTS, "443, 80; 443\n8080").unwrap(),
        "80,443,8080"
    );
    assert!(normalize_value(KEY_SERVICES_PORT_SCAN_PORTS, "70000").is_err());
    assert_eq!(
        normalize_value(KEY_SERVICES_LAN_SCAN_CIDRS, "192.168.1.55/24, 10.0.0.5/8").unwrap(),
        "10.0.0.0/8,192.168.1.0/24"
    );
    assert!(normalize_value(KEY_SERVICES_LAN_SCAN_CIDRS, "8.8.8.0/24").is_err());
    assert_eq!(
        normalize_value(KEY_DOCKER_ENDPOINT, "UNIX:///run/docker.sock").unwrap(),
        "unix:///run/docker.sock"
    );
    assert!(normalize_value(KEY_DOCKER_ENDPOINT, "//host/share").is_err());
    assert!(normalize_value(KEY_DOCKER_ENDPOINT, "ftp://192.0.2.10").is_err());

    let reject_outbound = |_: &str| Err("blocked by policy".to_owned());
    let err = normalize_value_with_outbound(
        KEY_DOCKER_ENDPOINT,
        "https://192.0.2.10:2376/v1?x=1",
        Some(&reject_outbound),
    )
    .unwrap_err();
    assert!(err.contains("outbound policy"), "{err}");

    let allow_outbound = |u: &str| Ok(u.to_owned());
    let ok = normalize_value_with_outbound(
        KEY_DOCKER_ENDPOINT,
        "https://192.0.2.10:2376/?a=1#frag",
        Some(&allow_outbound),
    )
    .unwrap();
    assert_eq!(ok, "https://192.0.2.10:2376");
}

// Risk: install-time env vars or low-power mode fail to pin keys against Hub
// overrides, or `webrtc_turn_pass` leaks in redacted maps.
#[test]
fn env_pins_low_power_and_redaction_match_go() {
    let env = Environment::from_pairs([
        ("LABTETHER_LOW_POWER_MODE", "true"),
        ("LABTETHER_DOCKER_SOCKET", "/run/custom.sock"),
        (
            "LABTETHER_WEBRTC_TURN_PASS_FILE",
            "/etc/labtether/turn-pass",
        ),
    ]);
    let pinned = env_pinned_settings(&env);
    assert!(pinned.contains(KEY_COLLECT_INTERVAL_SEC));
    assert!(pinned.contains(KEY_HEARTBEAT_INTERVAL_SEC));
    assert!(pinned.contains(KEY_SERVICES_PORT_SCAN_ENABLED));
    assert!(pinned.contains(KEY_DOCKER_ENDPOINT));
    assert!(pinned.contains(KEY_WEBRTC_TURN_PASS));
    assert!(!pinned.contains(KEY_LOG_LEVEL));

    let mut map = BTreeMap::new();
    map.insert(KEY_WEBRTC_TURN_PASS.to_owned(), "secret".to_owned());
    map.insert(KEY_LOG_LEVEL.to_owned(), "debug".to_owned());
    let redacted = redact_sensitive(&map);
    assert!(!redacted.contains_key(KEY_WEBRTC_TURN_PASS));
    assert_eq!(
        redacted.get(KEY_LOG_LEVEL).map(String::as_str),
        Some("debug")
    );
}

// Risk: agent-config.json fails to round-trip WebRTC/local-only keys or fails
// to honor local `allow_remote_overrides` written by `settings set`.
#[test]
fn settings_file_round_trip_and_startup_precedence() {
    let dir = std::env::temp_dir().join(format!("lt-cfg-settings-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let cfg_path = dir.join("agent-config.json");

    let mut values = BTreeMap::new();
    values.insert(KEY_ALLOW_REMOTE_OVERRIDES.to_owned(), "false".to_owned());
    values.insert(KEY_CAPTURE_FPS.to_owned(), "45".to_owned());
    values.insert(KEY_DOCKER_ENABLED.to_owned(), "false".to_owned());
    values.insert(
        KEY_TLS_CA_FILE.to_owned(),
        "/etc/labtether/ca.crt".to_owned(),
    );
    values.insert(KEY_WEBRTC_TURN_PASS.to_owned(), "pw123".to_owned());

    let encoded = settings_file::encode_settings_file(&values, None).unwrap();
    fs::write(&cfg_path, encoded).unwrap();

    let reloaded = settings_file::load_raw_map(&cfg_path).unwrap();
    assert_eq!(reloaded, values);

    let env = Environment::from_pairs([
        (
            "LABTETHER_TOKEN_FILE",
            dir.join("token").display().to_string(),
        ),
        (
            "LABTETHER_AGENT_SETTINGS_FILE",
            cfg_path.display().to_string(),
        ),
    ]);
    let settings = load(&env, &host()).unwrap().settings;
    assert!(!settings.allow_remote_overrides);
    assert_eq!(settings.webrtc.capture_fps, 45);
    assert_eq!(
        settings.webrtc.turn_pass.as_ref().map(|s| s.expose()),
        Some("pw123")
    );
    let snapshot = values_from_settings(&settings);
    assert_eq!(snapshot.len(), 31);
    assert_eq!(
        snapshot.get(KEY_CAPTURE_FPS).map(String::as_str),
        Some("45")
    );
    assert_eq!(
        snapshot.get(KEY_ALLOW_REMOTE_OVERRIDES).map(String::as_str),
        Some("false")
    );

    let _ = fs::remove_dir_all(&dir);
}
