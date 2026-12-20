//! Env-pinning rules, restart-only key list, runtime snapshot conversion, and
//! secret redaction for agent settings.
//!
//! Ported from Go's `settings_values.go`, `settings_env_pins.go`, and
//! `settings_restart.go`.

use std::collections::{BTreeMap, BTreeSet};

use crate::Settings;
use crate::agent_settings::{
    KEY_ALLOW_REMOTE_OVERRIDES, KEY_CAPTURE_FPS, KEY_COLLECT_INTERVAL_SEC,
    KEY_DOCKER_DISCOVERY_INTERVAL_SEC, KEY_DOCKER_ENABLED, KEY_DOCKER_ENDPOINT,
    KEY_FILES_ROOT_MODE, KEY_HEARTBEAT_INTERVAL_SEC, KEY_LOG_LEVEL, KEY_SERVICES_DOCKER_ENABLED,
    KEY_SERVICES_LAN_SCAN_CIDRS, KEY_SERVICES_LAN_SCAN_ENABLED, KEY_SERVICES_LAN_SCAN_MAX_HOSTS,
    KEY_SERVICES_LAN_SCAN_PORTS, KEY_SERVICES_PORT_SCAN_ENABLED,
    KEY_SERVICES_PORT_SCAN_INCLUDE_LISTENING, KEY_SERVICES_PORT_SCAN_PORTS,
    KEY_SERVICES_PROXY_CADDY_ENABLED, KEY_SERVICES_PROXY_ENABLED, KEY_SERVICES_PROXY_NPM_ENABLED,
    KEY_SERVICES_PROXY_TRAEFIK_ENABLED, KEY_TLS_CA_FILE, KEY_TLS_SKIP_VERIFY, KEY_WEBRTC_ENABLED,
    KEY_WEBRTC_STUN_URL, KEY_WEBRTC_TURN_PASS, KEY_WEBRTC_TURN_URL, KEY_WEBRTC_TURN_USER,
    KEY_WEBRTC_WAYLAND_EXPERIMENTAL_ENABLED, KEY_WEBRTC_WAYLAND_INPUT_BACKEND,
    KEY_WEBRTC_WAYLAND_PIPEWIRE_NODE_ID, definitions,
};
use crate::docker::DEFAULT_DOCKER_ENDPOINT;
use crate::env::Environment;
use crate::webrtc::{DEFAULT_CAPTURE_FPS, DEFAULT_STUN_URL, DEFAULT_WAYLAND_INPUT_BACKEND};

/// Keys read once at start that require a restart for changes to take effect.
/// Matches Go's `restartSettingKeys` (`settings_restart.go`).
pub const RESTART_SETTING_KEYS: &[&str] = &[
    KEY_DOCKER_ENABLED,
    KEY_DOCKER_ENDPOINT,
    KEY_DOCKER_DISCOVERY_INTERVAL_SEC,
    KEY_SERVICES_DOCKER_ENABLED,
    KEY_SERVICES_PROXY_ENABLED,
    KEY_SERVICES_PROXY_TRAEFIK_ENABLED,
    KEY_SERVICES_PROXY_CADDY_ENABLED,
    KEY_SERVICES_PROXY_NPM_ENABLED,
    KEY_SERVICES_PORT_SCAN_ENABLED,
    KEY_SERVICES_PORT_SCAN_INCLUDE_LISTENING,
    KEY_SERVICES_PORT_SCAN_PORTS,
    KEY_SERVICES_LAN_SCAN_ENABLED,
    KEY_SERVICES_LAN_SCAN_CIDRS,
    KEY_SERVICES_LAN_SCAN_PORTS,
    KEY_SERVICES_LAN_SCAN_MAX_HOSTS,
    KEY_WEBRTC_ENABLED,
    KEY_WEBRTC_WAYLAND_EXPERIMENTAL_ENABLED,
    KEY_WEBRTC_WAYLAND_PIPEWIRE_NODE_ID,
    KEY_WEBRTC_WAYLAND_INPUT_BACKEND,
];

/// Install-time environment variables that pin each Hub-managed setting.
const INSTALL_SETTING_ENV_VARS: &[(&str, &[&str])] = &[
    (KEY_COLLECT_INTERVAL_SEC, &["AGENT_COLLECT_INTERVAL"]),
    (KEY_HEARTBEAT_INTERVAL_SEC, &["AGENT_HEARTBEAT_INTERVAL"]),
    (KEY_DOCKER_ENABLED, &["LABTETHER_DOCKER_ENABLED"]),
    (KEY_DOCKER_ENDPOINT, &["LABTETHER_DOCKER_SOCKET"]),
    (
        KEY_DOCKER_DISCOVERY_INTERVAL_SEC,
        &["LABTETHER_DOCKER_DISCOVERY_INTERVAL"],
    ),
    (
        KEY_SERVICES_DOCKER_ENABLED,
        &["LABTETHER_SERVICES_DISCOVERY_DOCKER_ENABLED"],
    ),
    (
        KEY_SERVICES_PROXY_ENABLED,
        &[
            "LABTETHER_SERVICES_DISCOVERY_PROXY_ENABLED",
            "LABTETHER_PROXY_DISABLED",
        ],
    ),
    (
        KEY_SERVICES_PROXY_TRAEFIK_ENABLED,
        &["LABTETHER_SERVICES_DISCOVERY_PROXY_TRAEFIK_ENABLED"],
    ),
    (
        KEY_SERVICES_PROXY_CADDY_ENABLED,
        &["LABTETHER_SERVICES_DISCOVERY_PROXY_CADDY_ENABLED"],
    ),
    (
        KEY_SERVICES_PROXY_NPM_ENABLED,
        &["LABTETHER_SERVICES_DISCOVERY_PROXY_NPM_ENABLED"],
    ),
    (
        KEY_SERVICES_PORT_SCAN_ENABLED,
        &[
            "LABTETHER_SERVICES_DISCOVERY_PORT_SCAN_ENABLED",
            "LABTETHER_WEBSVC_PORTSCAN_DISABLED",
        ],
    ),
    (
        KEY_SERVICES_PORT_SCAN_INCLUDE_LISTENING,
        &[
            "LABTETHER_SERVICES_DISCOVERY_PORT_SCAN_INCLUDE_LISTENING",
            "LABTETHER_WEBSVC_PORTSCAN_INCLUDE_LISTENING",
        ],
    ),
    (
        KEY_SERVICES_PORT_SCAN_PORTS,
        &[
            "LABTETHER_SERVICES_DISCOVERY_PORT_SCAN_PORTS",
            "LABTETHER_WEBSVC_PORTSCAN_PORTS",
        ],
    ),
    (
        KEY_SERVICES_LAN_SCAN_ENABLED,
        &["LABTETHER_SERVICES_DISCOVERY_LAN_SCAN_ENABLED"],
    ),
    (
        KEY_SERVICES_LAN_SCAN_CIDRS,
        &["LABTETHER_SERVICES_DISCOVERY_LAN_SCAN_CIDRS"],
    ),
    (
        KEY_SERVICES_LAN_SCAN_PORTS,
        &["LABTETHER_SERVICES_DISCOVERY_LAN_SCAN_PORTS"],
    ),
    (
        KEY_SERVICES_LAN_SCAN_MAX_HOSTS,
        &["LABTETHER_SERVICES_DISCOVERY_LAN_SCAN_MAX_HOSTS"],
    ),
    (KEY_FILES_ROOT_MODE, &["LABTETHER_FILES_ROOT_MODE"]),
    (KEY_WEBRTC_ENABLED, &["LABTETHER_WEBRTC_ENABLED"]),
    (KEY_WEBRTC_STUN_URL, &["LABTETHER_WEBRTC_STUN_URL"]),
    (KEY_WEBRTC_TURN_URL, &["LABTETHER_WEBRTC_TURN_URL"]),
    (KEY_WEBRTC_TURN_USER, &["LABTETHER_WEBRTC_TURN_USER"]),
    (
        KEY_WEBRTC_TURN_PASS,
        &[
            "LABTETHER_WEBRTC_TURN_PASS",
            "LABTETHER_WEBRTC_TURN_PASS_FILE",
        ],
    ),
    (
        KEY_WEBRTC_WAYLAND_EXPERIMENTAL_ENABLED,
        &["LABTETHER_WEBRTC_WAYLAND_EXPERIMENTAL_ENABLED"],
    ),
    (
        KEY_WEBRTC_WAYLAND_PIPEWIRE_NODE_ID,
        &["LABTETHER_WEBRTC_WAYLAND_PIPEWIRE_NODE_ID"],
    ),
    (
        KEY_WEBRTC_WAYLAND_INPUT_BACKEND,
        &["LABTETHER_WEBRTC_WAYLAND_INPUT_BACKEND"],
    ),
    (KEY_CAPTURE_FPS, &["LABTETHER_CAPTURE_FPS"]),
    (KEY_LOG_LEVEL, &["LABTETHER_LOG_LEVEL"]),
];

const LOW_POWER_SETTING_KEYS: &[&str] = &[
    KEY_COLLECT_INTERVAL_SEC,
    KEY_HEARTBEAT_INTERVAL_SEC,
    KEY_DOCKER_DISCOVERY_INTERVAL_SEC,
    KEY_SERVICES_PORT_SCAN_ENABLED,
    KEY_SERVICES_PORT_SCAN_INCLUDE_LISTENING,
];

pub fn install_env_vars(key: &str) -> &'static [&'static str] {
    let trimmed = key.trim();
    INSTALL_SETTING_ENV_VARS
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(trimmed))
        .map_or(&[], |(_, vars)| *vars)
}

pub fn default_values() -> BTreeMap<String, String> {
    definitions()
        .iter()
        .map(|def| (def.key.to_owned(), def.default_value.to_owned()))
        .collect()
}

/// Returns the set of Hub-managed keys pinned by install-time environment
/// variables (or `LABTETHER_LOW_POWER_MODE=true`), matching Go's
/// `envPinnedSettings`.
pub fn env_pinned_settings(env: &Environment) -> BTreeSet<String> {
    let mut pinned = BTreeSet::new();
    for &(key, vars) in INSTALL_SETTING_ENV_VARS {
        if vars.iter().any(|name| env.get(name).is_some()) {
            pinned.insert(key.to_owned());
        }
    }
    if env.bool_or("LABTETHER_LOW_POWER_MODE", false) {
        for &key in LOW_POWER_SETTING_KEYS {
            pinned.insert(key.to_owned());
        }
    }
    pinned
}

fn join_ports(ports: &[u16]) -> String {
    ports
        .iter()
        .map(u16::to_string)
        .collect::<Vec<_>>()
        .join(",")
}

fn or_default(raw: &str, fallback: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        fallback.to_owned()
    } else {
        trimmed.to_owned()
    }
}

/// Computes the 31-key string map representing `settings`, matching Go's
/// `AgentSettingValuesFromConfig`.
pub fn values_from_settings(settings: &Settings) -> BTreeMap<String, String> {
    let mut out = default_values();
    let ws = &settings.web_services;
    let rtc = &settings.webrtc;
    let disc = settings.docker.discovery_interval.as_secs();
    let max_hosts = if ws.lan_scan.max_hosts == 0 {
        64
    } else {
        ws.lan_scan.max_hosts
    };
    let fps = if rtc.capture_fps == 0 {
        DEFAULT_CAPTURE_FPS
    } else {
        rtc.capture_fps
    };
    let pairs: [(&str, String); 31] = [
        (
            KEY_COLLECT_INTERVAL_SEC,
            settings.collect_interval.as_secs().to_string(),
        ),
        (
            KEY_HEARTBEAT_INTERVAL_SEC,
            settings.heartbeat_interval.as_secs().to_string(),
        ),
        (KEY_DOCKER_ENABLED, settings.docker.mode.as_str().to_owned()),
        (
            KEY_DOCKER_ENDPOINT,
            or_default(&settings.docker.endpoint, DEFAULT_DOCKER_ENDPOINT),
        ),
        (
            KEY_DOCKER_DISCOVERY_INTERVAL_SEC,
            if disc == 0 { 30 } else { disc }.to_string(),
        ),
        (KEY_SERVICES_DOCKER_ENABLED, ws.docker_enabled.to_string()),
        (KEY_SERVICES_PROXY_ENABLED, ws.proxy.enabled.to_string()),
        (
            KEY_SERVICES_PROXY_TRAEFIK_ENABLED,
            ws.proxy.traefik.to_string(),
        ),
        (KEY_SERVICES_PROXY_CADDY_ENABLED, ws.proxy.caddy.to_string()),
        (KEY_SERVICES_PROXY_NPM_ENABLED, ws.proxy.npm.to_string()),
        (
            KEY_SERVICES_PORT_SCAN_ENABLED,
            ws.port_scan.enabled.to_string(),
        ),
        (
            KEY_SERVICES_PORT_SCAN_INCLUDE_LISTENING,
            ws.port_scan.include_listening.to_string(),
        ),
        (
            KEY_SERVICES_PORT_SCAN_PORTS,
            join_ports(&ws.port_scan.ports),
        ),
        (
            KEY_SERVICES_LAN_SCAN_ENABLED,
            ws.lan_scan.enabled.to_string(),
        ),
        (KEY_SERVICES_LAN_SCAN_CIDRS, ws.lan_scan.cidrs.join(",")),
        (KEY_SERVICES_LAN_SCAN_PORTS, join_ports(&ws.lan_scan.ports)),
        (KEY_SERVICES_LAN_SCAN_MAX_HOSTS, max_hosts.to_string()),
        (
            KEY_FILES_ROOT_MODE,
            or_default(&settings.files_root_mode.to_ascii_lowercase(), "home"),
        ),
        (KEY_WEBRTC_ENABLED, rtc.enabled.to_string()),
        (
            KEY_WEBRTC_STUN_URL,
            or_default(&rtc.stun_url, DEFAULT_STUN_URL),
        ),
        (KEY_WEBRTC_TURN_URL, rtc.turn_url.trim().to_owned()),
        (KEY_WEBRTC_TURN_USER, rtc.turn_user.trim().to_owned()),
        (
            KEY_WEBRTC_TURN_PASS,
            rtc.turn_pass
                .as_ref()
                .map(|s| s.expose().trim().to_owned())
                .unwrap_or_default(),
        ),
        (
            KEY_WEBRTC_WAYLAND_EXPERIMENTAL_ENABLED,
            rtc.wayland_experimental_enabled.to_string(),
        ),
        (
            KEY_WEBRTC_WAYLAND_PIPEWIRE_NODE_ID,
            rtc.wayland_pipewire_node_id.trim().to_owned(),
        ),
        (
            KEY_WEBRTC_WAYLAND_INPUT_BACKEND,
            or_default(
                &rtc.wayland_input_backend.to_ascii_lowercase(),
                DEFAULT_WAYLAND_INPUT_BACKEND,
            ),
        ),
        (KEY_CAPTURE_FPS, fps.to_string()),
        (KEY_TLS_SKIP_VERIFY, settings.tls.skip_verify.to_string()),
        (
            KEY_TLS_CA_FILE,
            settings
                .tls
                .ca_file
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_default(),
        ),
        (
            KEY_ALLOW_REMOTE_OVERRIDES,
            settings.allow_remote_overrides.to_string(),
        ),
        (KEY_LOG_LEVEL, settings.log_level.as_str().to_owned()),
    ];
    for (k, v) in pairs {
        out.insert(k.to_owned(), v);
    }
    out
}

/// Drops sensitive setting values (`webrtc_turn_pass`) before sending to Hub.
pub fn redact_sensitive(values: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    values
        .iter()
        .filter(|(k, _)| k.as_str() != KEY_WEBRTC_TURN_PASS)
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect()
}
