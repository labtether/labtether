//! `agent-config.json`, the file the Go agent writes for local and Hub
//! settings (`sysconfig/settings_file.go`).

use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::LogLevel;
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
    KEY_WEBRTC_WAYLAND_PIPEWIRE_NODE_ID, OutboundValidator, definition_by_key, normalize_value,
    normalize_value_with_outbound, utc_rfc3339_now,
};
use crate::docker::FileDocker;
use crate::env::parse_go_bool;
use crate::files::{self, MAX_STATE_FILE_BYTES};
use crate::web_lan_scan::{FileLanScan, normalize_cidr_list, parse_max_hosts};
use crate::web_proxy::FileProxy;
use crate::web_services::{FileServices, normalize_port_list};
use crate::webrtc::{FileWebRtc, MAX_CAPTURE_FPS, MIN_CAPTURE_FPS};

const AGENT_SETTINGS_FILE_VERSION: i32 = 1;

#[derive(Deserialize)]
struct RawFile {
    #[serde(default)]
    values: BTreeMap<String, String>,
}

#[derive(Serialize)]
struct SavedFile<'a> {
    version: i32,
    values: &'a BTreeMap<String, String>,
    updated_at: String,
}

/// The values found in the file, already checked.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct FileValues {
    pub collect_interval_sec: Option<u64>,
    pub heartbeat_interval_sec: Option<u64>,
    pub log_level: Option<LogLevel>,
    pub tls_skip_verify: Option<bool>,
    /// Present means the file sets it, even to the empty string.
    pub tls_ca_file: Option<String>,
    pub allow_remote_overrides: Option<bool>,
    pub files_root_mode: Option<String>,
    pub docker: FileDocker,
    /// The `services_discovery_*` keys, switches read with Go's `ParseBool`.
    pub services: FileServices,
    pub webrtc: FileWebRtc,
}

/// Why the file was not used.
#[derive(Debug, thiserror::Error)]
pub enum SettingsFileError {
    #[error("cannot read {path}: {source}")]
    Read {
        path: String,
        source: files::ReadError,
    },
    #[error("{path} is not valid JSON: {source}")]
    Parse {
        path: String,
        source: serde_json::Error,
    },
}

/// Reads the file for startup configuration. A missing file gives defaults.
pub(crate) fn load(path: &Path) -> Result<FileValues, SettingsFileError> {
    let raw = read_raw(path)?;
    Ok(parse_values(&raw.values))
}

/// Loads `agent-config.json` as a normalized map of known keys, matching Go's
/// `LoadAgentSettingsFile`. Unknown or invalid keys are skipped; a missing
/// file returns an empty map.
pub fn load_raw_map(path: &Path) -> Result<BTreeMap<String, String>, SettingsFileError> {
    if path.as_os_str().is_empty() {
        return Ok(BTreeMap::new());
    }
    let raw = read_raw(path)?;
    let mut values = BTreeMap::new();
    for (key, value) in raw.values {
        let Some(def) = definition_by_key(&key) else {
            continue;
        };
        let Ok(normalized) = normalize_value(def.key, &value) else {
            continue;
        };
        values.insert(def.key.to_owned(), normalized);
    }
    Ok(values)
}

/// Validates and serializes `values` into the `agent-config.json` format
/// (`version: 1`, `values`, `updated_at`), ready for atomic private writing.
pub fn encode_settings_file(
    values: &BTreeMap<String, String>,
    outbound_check: Option<OutboundValidator<'_>>,
) -> Result<Vec<u8>, String> {
    let mut normalized = BTreeMap::new();
    for (key, value) in values {
        let def =
            definition_by_key(key).ok_or_else(|| format!("unknown agent setting key: {key}"))?;
        let nv = normalize_value_with_outbound(def.key, value, outbound_check)?;
        normalized.insert(def.key.to_owned(), nv);
    }
    let payload = SavedFile {
        version: AGENT_SETTINGS_FILE_VERSION,
        values: &normalized,
        updated_at: utc_rfc3339_now(),
    };
    serde_json::to_vec_pretty(&payload).map_err(|err| err.to_string())
}

fn read_raw(path: &Path) -> Result<RawFile, SettingsFileError> {
    let data = match files::read_bounded(path, MAX_STATE_FILE_BYTES) {
        Ok(data) => data,
        Err(error) if error.is_not_found() => {
            return Ok(RawFile {
                values: BTreeMap::new(),
            });
        }
        Err(source) => {
            return Err(SettingsFileError::Read {
                path: path.display().to_string(),
                source,
            });
        }
    };
    serde_json::from_slice(&data).map_err(|source| SettingsFileError::Parse {
        path: path.display().to_string(),
        source,
    })
}

fn parse_values(values: &BTreeMap<String, String>) -> FileValues {
    let get = |key: &str| values.get(key).map(|value| value.trim());
    FileValues {
        collect_interval_sec: get(KEY_COLLECT_INTERVAL_SEC)
            .and_then(|raw| raw.parse::<u64>().ok())
            .filter(|seconds| (2..=300).contains(seconds)),
        heartbeat_interval_sec: get(KEY_HEARTBEAT_INTERVAL_SEC)
            .and_then(|raw| raw.parse::<u64>().ok())
            .filter(|seconds| (5..=600).contains(seconds)),
        log_level: get(KEY_LOG_LEVEL).and_then(LogLevel::parse),
        tls_skip_verify: get(KEY_TLS_SKIP_VERIFY).and_then(parse_go_bool),
        tls_ca_file: get(KEY_TLS_CA_FILE).map(str::to_owned),
        allow_remote_overrides: get(KEY_ALLOW_REMOTE_OVERRIDES).and_then(parse_go_bool),
        files_root_mode: get(KEY_FILES_ROOT_MODE)
            .map(str::to_ascii_lowercase)
            .filter(|mode| matches!(mode.as_str(), "home" | "full")),
        docker: FileDocker {
            enabled: get(KEY_DOCKER_ENABLED)
                .filter(|raw| !raw.is_empty())
                .map(str::to_owned),
            endpoint: get(KEY_DOCKER_ENDPOINT)
                .filter(|raw| !raw.is_empty())
                .map(str::to_owned),
            interval_sec: get(KEY_DOCKER_DISCOVERY_INTERVAL_SEC)
                .and_then(|raw| raw.parse::<u64>().ok())
                .filter(|seconds| (5..=3600).contains(seconds)),
        },
        services: FileServices {
            docker_enabled: get(KEY_SERVICES_DOCKER_ENABLED).and_then(parse_go_bool),
            port_scan_enabled: get(KEY_SERVICES_PORT_SCAN_ENABLED).and_then(parse_go_bool),
            port_scan_include_listening: get(KEY_SERVICES_PORT_SCAN_INCLUDE_LISTENING)
                .and_then(parse_go_bool),
            port_scan_ports: get(KEY_SERVICES_PORT_SCAN_PORTS).and_then(normalize_port_list),
            lan_scan: FileLanScan {
                enabled: get(KEY_SERVICES_LAN_SCAN_ENABLED).and_then(parse_go_bool),
                cidrs: get(KEY_SERVICES_LAN_SCAN_CIDRS).and_then(normalize_cidr_list),
                ports: get(KEY_SERVICES_LAN_SCAN_PORTS).and_then(normalize_port_list),
                max_hosts: get(KEY_SERVICES_LAN_SCAN_MAX_HOSTS).and_then(parse_max_hosts),
            },
            proxy: FileProxy {
                enabled: get(KEY_SERVICES_PROXY_ENABLED).and_then(parse_go_bool),
                traefik: get(KEY_SERVICES_PROXY_TRAEFIK_ENABLED).and_then(parse_go_bool),
                caddy: get(KEY_SERVICES_PROXY_CADDY_ENABLED).and_then(parse_go_bool),
                npm: get(KEY_SERVICES_PROXY_NPM_ENABLED).and_then(parse_go_bool),
            },
        },
        webrtc: FileWebRtc {
            enabled: get(KEY_WEBRTC_ENABLED).and_then(parse_go_bool),
            stun_url: get(KEY_WEBRTC_STUN_URL)
                .filter(|raw| !raw.is_empty())
                .map(str::to_owned),
            turn_url: get(KEY_WEBRTC_TURN_URL).map(str::to_owned),
            turn_user: get(KEY_WEBRTC_TURN_USER).map(str::to_owned),
            turn_pass: get(KEY_WEBRTC_TURN_PASS).map(str::to_owned),
            wayland_experimental_enabled: get(KEY_WEBRTC_WAYLAND_EXPERIMENTAL_ENABLED)
                .and_then(parse_go_bool),
            wayland_pipewire_node_id: get(KEY_WEBRTC_WAYLAND_PIPEWIRE_NODE_ID).map(str::to_owned),
            wayland_input_backend: get(KEY_WEBRTC_WAYLAND_INPUT_BACKEND)
                .map(str::to_ascii_lowercase)
                .filter(|b| matches!(b.as_str(), "auto" | "none" | "ydotool")),
            capture_fps: get(KEY_CAPTURE_FPS)
                .and_then(|raw| raw.parse::<u32>().ok())
                .filter(|fps| (MIN_CAPTURE_FPS..=MAX_CAPTURE_FPS).contains(fps)),
        },
    }
}
