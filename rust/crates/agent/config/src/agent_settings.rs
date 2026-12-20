//! Complete catalog of the 31 agent setting definitions.
//!
//! Ported from Go's `internal/agentcore/sysconfig/settings_definitions.go`.

use crate::docker::DEFAULT_DOCKER_ENDPOINT;
use crate::webrtc::{DEFAULT_STUN_URL, DEFAULT_WAYLAND_INPUT_BACKEND};

pub use crate::agent_settings_validate::{
    OutboundValidator, format_values_json, normalize_value, normalize_value_with_outbound,
    utc_rfc3339, utc_rfc3339_nano_now, utc_rfc3339_now,
};
pub use crate::agent_settings_values::{
    RESTART_SETTING_KEYS, default_values, env_pinned_settings, install_env_vars, redact_sensitive,
    values_from_settings,
};

pub const KEY_COLLECT_INTERVAL_SEC: &str = "collect_interval_sec";
pub const KEY_HEARTBEAT_INTERVAL_SEC: &str = "heartbeat_interval_sec";
pub const KEY_DOCKER_ENABLED: &str = "docker_enabled";
pub const KEY_DOCKER_ENDPOINT: &str = "docker_endpoint";
pub const KEY_DOCKER_DISCOVERY_INTERVAL_SEC: &str = "docker_discovery_interval_sec";
pub const KEY_SERVICES_DOCKER_ENABLED: &str = "services_discovery_docker_enabled";
pub const KEY_SERVICES_PROXY_ENABLED: &str = "services_discovery_proxy_enabled";
pub const KEY_SERVICES_PROXY_TRAEFIK_ENABLED: &str = "services_discovery_proxy_traefik_enabled";
pub const KEY_SERVICES_PROXY_CADDY_ENABLED: &str = "services_discovery_proxy_caddy_enabled";
pub const KEY_SERVICES_PROXY_NPM_ENABLED: &str = "services_discovery_proxy_npm_enabled";
pub const KEY_SERVICES_PORT_SCAN_ENABLED: &str = "services_discovery_port_scan_enabled";
pub const KEY_SERVICES_PORT_SCAN_INCLUDE_LISTENING: &str =
    "services_discovery_port_scan_include_listening";
pub const KEY_SERVICES_PORT_SCAN_PORTS: &str = "services_discovery_port_scan_ports";
pub const KEY_SERVICES_LAN_SCAN_ENABLED: &str = "services_discovery_lan_scan_enabled";
pub const KEY_SERVICES_LAN_SCAN_CIDRS: &str = "services_discovery_lan_scan_cidrs";
pub const KEY_SERVICES_LAN_SCAN_PORTS: &str = "services_discovery_lan_scan_ports";
pub const KEY_SERVICES_LAN_SCAN_MAX_HOSTS: &str = "services_discovery_lan_scan_max_hosts";
pub const KEY_FILES_ROOT_MODE: &str = "files_root_mode";
pub const KEY_WEBRTC_ENABLED: &str = "webrtc_enabled";
pub const KEY_WEBRTC_STUN_URL: &str = "webrtc_stun_url";
pub const KEY_WEBRTC_TURN_URL: &str = "webrtc_turn_url";
pub const KEY_WEBRTC_TURN_USER: &str = "webrtc_turn_user";
pub const KEY_WEBRTC_TURN_PASS: &str = "webrtc_turn_pass";
pub const KEY_WEBRTC_WAYLAND_EXPERIMENTAL_ENABLED: &str = "webrtc_wayland_experimental_enabled";
pub const KEY_WEBRTC_WAYLAND_PIPEWIRE_NODE_ID: &str = "webrtc_wayland_pipewire_node_id";
pub const KEY_WEBRTC_WAYLAND_INPUT_BACKEND: &str = "webrtc_wayland_input_backend";
pub const KEY_CAPTURE_FPS: &str = "capture_fps";
pub const KEY_TLS_SKIP_VERIFY: &str = "tls_skip_verify";
pub const KEY_TLS_CA_FILE: &str = "tls_ca_file";
pub const KEY_ALLOW_REMOTE_OVERRIDES: &str = "allow_remote_overrides";
pub const KEY_LOG_LEVEL: &str = "log_level";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingType {
    String,
    Int,
    Bool,
    Enum,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SettingDefinition {
    pub key: &'static str,
    pub label: &'static str,
    pub description: &'static str,
    pub kind: SettingType,
    pub default_value: &'static str,
    pub min_int: Option<i64>,
    pub max_int: Option<i64>,
    pub allowed_values: &'static [&'static str],
    pub restart_required: bool,
    pub hub_managed: bool,
    pub local_only: bool,
}

const fn def_str(
    key: &'static str,
    label: &'static str,
    description: &'static str,
    default_value: &'static str,
    restart_required: bool,
    hub_managed: bool,
    local_only: bool,
) -> SettingDefinition {
    SettingDefinition {
        key,
        label,
        description,
        kind: SettingType::String,
        default_value,
        min_int: None,
        max_int: None,
        allowed_values: &[],
        restart_required,
        hub_managed,
        local_only,
    }
}

const fn def_bool(
    key: &'static str,
    label: &'static str,
    description: &'static str,
    default_value: &'static str,
    restart_required: bool,
    hub_managed: bool,
    local_only: bool,
) -> SettingDefinition {
    SettingDefinition {
        key,
        label,
        description,
        kind: SettingType::Bool,
        default_value,
        min_int: None,
        max_int: None,
        allowed_values: &[],
        restart_required,
        hub_managed,
        local_only,
    }
}

const fn def_int(
    key: &'static str,
    label: &'static str,
    description: &'static str,
    default_value: &'static str,
    min_int: i64,
    max_int: i64,
    restart_required: bool,
) -> SettingDefinition {
    SettingDefinition {
        key,
        label,
        description,
        kind: SettingType::Int,
        default_value,
        min_int: Some(min_int),
        max_int: Some(max_int),
        allowed_values: &[],
        restart_required,
        hub_managed: true,
        local_only: false,
    }
}

const fn def_enum(
    key: &'static str,
    label: &'static str,
    description: &'static str,
    default_value: &'static str,
    allowed_values: &'static [&'static str],
    restart_required: bool,
) -> SettingDefinition {
    SettingDefinition {
        key,
        label,
        description,
        kind: SettingType::Enum,
        default_value,
        min_int: None,
        max_int: None,
        allowed_values,
        restart_required,
        hub_managed: true,
        local_only: false,
    }
}

const DEFINITIONS: &[SettingDefinition] = &[
    def_int(
        KEY_COLLECT_INTERVAL_SEC,
        "Collect Interval",
        "Telemetry collection interval in seconds.",
        "10",
        2,
        300,
        false,
    ),
    def_int(
        KEY_HEARTBEAT_INTERVAL_SEC,
        "Heartbeat Interval",
        "Heartbeat publish interval in seconds.",
        "20",
        5,
        600,
        false,
    ),
    def_enum(
        KEY_DOCKER_ENABLED,
        "Docker Enabled",
        "Docker collector mode: auto, enabled, or disabled.",
        "auto",
        &["auto", "true", "false"],
        true,
    ),
    def_str(
        KEY_DOCKER_ENDPOINT,
        "Docker Endpoint",
        "Docker endpoint path or URL.",
        DEFAULT_DOCKER_ENDPOINT,
        true,
        true,
        false,
    ),
    def_int(
        KEY_DOCKER_DISCOVERY_INTERVAL_SEC,
        "Docker Discovery Interval",
        "Docker discovery/stats interval in seconds.",
        "30",
        5,
        3600,
        true,
    ),
    def_bool(
        KEY_SERVICES_DOCKER_ENABLED,
        "Services: Docker Discovery Enabled",
        "When enabled, discover services from Docker container metadata and ports.",
        "true",
        true,
        true,
        false,
    ),
    def_bool(
        KEY_SERVICES_PROXY_ENABLED,
        "Services: Proxy API Discovery Enabled",
        "When enabled, query supported reverse-proxy APIs for routed services.",
        "true",
        true,
        true,
        false,
    ),
    def_bool(
        KEY_SERVICES_PROXY_TRAEFIK_ENABLED,
        "Services: Traefik API Discovery",
        "Include Traefik API routes in service discovery.",
        "true",
        true,
        true,
        false,
    ),
    def_bool(
        KEY_SERVICES_PROXY_CADDY_ENABLED,
        "Services: Caddy API Discovery",
        "Include Caddy admin API routes in service discovery.",
        "true",
        true,
        true,
        false,
    ),
    def_bool(
        KEY_SERVICES_PROXY_NPM_ENABLED,
        "Services: Nginx Proxy Manager API Discovery",
        "Include Nginx Proxy Manager API routes in service discovery.",
        "true",
        true,
        true,
        false,
    ),
    def_bool(
        KEY_SERVICES_PORT_SCAN_ENABLED,
        "Services: Local Port Scan Enabled",
        "When enabled, probe local host ports for services not found via Docker/proxy APIs.",
        "true",
        true,
        true,
        false,
    ),
    def_bool(
        KEY_SERVICES_PORT_SCAN_INCLUDE_LISTENING,
        "Services: Local Scan Include Listening Ports",
        "Augment configured local scan ports with currently listening TCP sockets.",
        "true",
        true,
        true,
        false,
    ),
    def_str(
        KEY_SERVICES_PORT_SCAN_PORTS,
        "Services: Local Scan Port List",
        "Optional comma/newline separated local port list. Empty uses built-in defaults.",
        "",
        true,
        true,
        false,
    ),
    def_bool(
        KEY_SERVICES_LAN_SCAN_ENABLED,
        "Services: LAN CIDR Scan Enabled",
        "When enabled, probe configured CIDR ranges for web services.",
        "false",
        true,
        true,
        false,
    ),
    def_str(
        KEY_SERVICES_LAN_SCAN_CIDRS,
        "Services: LAN CIDR Ranges",
        "Comma/newline separated private CIDRs to scan when LAN scan is enabled.",
        "",
        true,
        true,
        false,
    ),
    def_str(
        KEY_SERVICES_LAN_SCAN_PORTS,
        "Services: LAN Scan Port List",
        "Optional comma/newline separated LAN port list. Empty uses built-in defaults.",
        "",
        true,
        true,
        false,
    ),
    def_int(
        KEY_SERVICES_LAN_SCAN_MAX_HOSTS,
        "Services: LAN Scan Host Cap",
        "Maximum number of LAN hosts probed per scan cycle.",
        "64",
        1,
        1024,
        true,
    ),
    def_enum(
        KEY_FILES_ROOT_MODE,
        "Files Root Mode",
        "File browser scope: home (sandboxed) or full (entire filesystem).",
        "home",
        &["home", "full"],
        true,
    ),
    def_bool(
        KEY_WEBRTC_ENABLED,
        "WebRTC Enabled",
        "Enable WebRTC remote streaming when dependencies are available.",
        "true",
        true,
        true,
        false,
    ),
    def_str(
        KEY_WEBRTC_STUN_URL,
        "WebRTC STUN URL",
        "STUN server URL used for NAT traversal.",
        DEFAULT_STUN_URL,
        false,
        true,
        false,
    ),
    def_str(
        KEY_WEBRTC_TURN_URL,
        "WebRTC TURN URL",
        "Optional TURN server URL used when direct ICE fails.",
        "",
        false,
        true,
        false,
    ),
    def_str(
        KEY_WEBRTC_TURN_USER,
        "WebRTC TURN Username",
        "Optional TURN username.",
        "",
        false,
        true,
        false,
    ),
    def_str(
        KEY_WEBRTC_TURN_PASS,
        "WebRTC TURN Password",
        "Optional TURN password.",
        "",
        false,
        true,
        false,
    ),
    def_bool(
        KEY_WEBRTC_WAYLAND_EXPERIMENTAL_ENABLED,
        "Wayland WebRTC Experimental",
        "Enable the experimental Wayland real-desktop WebRTC backend on Linux.",
        "false",
        true,
        true,
        false,
    ),
    def_str(
        KEY_WEBRTC_WAYLAND_PIPEWIRE_NODE_ID,
        "Wayland PipeWire Node ID",
        "PipeWire node ID used by the experimental Wayland WebRTC backend.",
        "",
        true,
        true,
        false,
    ),
    def_enum(
        KEY_WEBRTC_WAYLAND_INPUT_BACKEND,
        "Wayland Input Backend",
        "Input injector used by the experimental Wayland WebRTC backend.",
        DEFAULT_WAYLAND_INPUT_BACKEND,
        &["auto", "none", "ydotool"],
        true,
    ),
    def_int(
        KEY_CAPTURE_FPS,
        "Capture FPS",
        "Target capture frame rate for WebRTC sessions.",
        "30",
        5,
        120,
        false,
    ),
    def_bool(
        KEY_TLS_SKIP_VERIFY,
        "TLS Skip Verify",
        "Skip TLS certificate verification (bootstrap use only).",
        "false",
        true,
        false,
        true,
    ),
    def_str(
        KEY_TLS_CA_FILE,
        "TLS CA File",
        "Path to CA certificate PEM used to verify the hub TLS certificate.",
        "",
        true,
        false,
        true,
    ),
    def_bool(
        KEY_ALLOW_REMOTE_OVERRIDES,
        "Allow Remote Overrides",
        "Allow hub-side settings updates to be applied remotely.",
        "true",
        false,
        false,
        true,
    ),
    def_enum(
        KEY_LOG_LEVEL,
        "Log Level",
        "Agent log verbosity.",
        "info",
        &["debug", "info", "warn", "error"],
        false,
    ),
];

pub fn definitions() -> &'static [SettingDefinition] {
    DEFINITIONS
}

pub fn definition_by_key(key: &str) -> Option<&'static SettingDefinition> {
    let trimmed = key.trim();
    DEFINITIONS
        .iter()
        .find(|def| def.key.eq_ignore_ascii_case(trimmed))
}
