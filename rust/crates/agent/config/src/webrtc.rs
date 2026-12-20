//! WebRTC and capture settings, ported from Go's `LoadConfig` (`config.go`)
//! and `sysconfig/settings_definitions.go`.
//!
//! Install-time environment variables win over `agent-config.json`; when unset,
//! values from `agent-config.json` override the built-in defaults.

use std::path::Path;

use crate::env::Environment;
use crate::files::{self, MAX_SECRET_FILE_BYTES};
use crate::secret::Secret;

pub const DEFAULT_STUN_URL: &str = "stun:stun.l.google.com:19302";
pub const DEFAULT_WAYLAND_INPUT_BACKEND: &str = "auto";
pub const DEFAULT_CAPTURE_FPS: u32 = 30;
pub const MIN_CAPTURE_FPS: u32 = 5;
pub const MAX_CAPTURE_FPS: u32 = 120;

const ENV_ENABLED: &str = "LABTETHER_WEBRTC_ENABLED";
const ENV_STUN_URL: &str = "LABTETHER_WEBRTC_STUN_URL";
const ENV_TURN_URL: &str = "LABTETHER_WEBRTC_TURN_URL";
const ENV_TURN_USER: &str = "LABTETHER_WEBRTC_TURN_USER";
const ENV_TURN_PASS: &str = "LABTETHER_WEBRTC_TURN_PASS";
const ENV_TURN_PASS_FILE: &str = "LABTETHER_WEBRTC_TURN_PASS_FILE";
const ENV_WAYLAND_EXP: &str = "LABTETHER_WEBRTC_WAYLAND_EXPERIMENTAL_ENABLED";
const ENV_WAYLAND_NODE: &str = "LABTETHER_WEBRTC_WAYLAND_PIPEWIRE_NODE_ID";
const ENV_WAYLAND_INPUT: &str = "LABTETHER_WEBRTC_WAYLAND_INPUT_BACKEND";
const ENV_CAPTURE_FPS: &str = "LABTETHER_CAPTURE_FPS";

/// WebRTC remote desktop and capture settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebRtcSettings {
    pub enabled: bool,
    pub stun_url: String,
    pub turn_url: String,
    pub turn_user: String,
    pub turn_pass: Option<Secret>,
    pub wayland_experimental_enabled: bool,
    pub wayland_pipewire_node_id: String,
    pub wayland_input_backend: String,
    pub capture_fps: u32,
}

impl Default for WebRtcSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            stun_url: DEFAULT_STUN_URL.to_owned(),
            turn_url: String::new(),
            turn_user: String::new(),
            turn_pass: None,
            wayland_experimental_enabled: false,
            wayland_pipewire_node_id: String::new(),
            wayland_input_backend: DEFAULT_WAYLAND_INPUT_BACKEND.to_owned(),
            capture_fps: DEFAULT_CAPTURE_FPS,
        }
    }
}

/// WebRTC values read from `agent-config.json`.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct FileWebRtc {
    pub enabled: Option<bool>,
    pub stun_url: Option<String>,
    pub turn_url: Option<String>,
    pub turn_user: Option<String>,
    pub turn_pass: Option<String>,
    pub wayland_experimental_enabled: Option<bool>,
    pub wayland_pipewire_node_id: Option<String>,
    pub wayland_input_backend: Option<String>,
    pub capture_fps: Option<u32>,
}

pub(crate) fn load(env: &Environment, file: &FileWebRtc) -> WebRtcSettings {
    let enabled = match (env.get(ENV_ENABLED), file.enabled) {
        (None, Some(v)) => v,
        _ => env.bool_or(ENV_ENABLED, true),
    };
    let stun_url = match (env.get(ENV_STUN_URL), file.stun_url.as_deref()) {
        (None, Some(v)) if !v.is_empty() => v.to_owned(),
        (Some(v), _) => v.to_owned(),
        _ => DEFAULT_STUN_URL.to_owned(),
    };
    let turn_url = match (env.get(ENV_TURN_URL), file.turn_url.as_deref()) {
        (None, Some(v)) => v.to_owned(),
        (Some(v), _) => v.to_owned(),
        _ => String::new(),
    };
    let turn_user = match (env.get(ENV_TURN_USER), file.turn_user.as_deref()) {
        (None, Some(v)) => v.to_owned(),
        (Some(v), _) => v.to_owned(),
        _ => String::new(),
    };

    let turn_pass_env = env.get(ENV_TURN_PASS);
    let turn_pass_file_env = env.get(ENV_TURN_PASS_FILE);
    let turn_pass = if let Some(raw) = turn_pass_env {
        Secret::new(raw)
    } else if let Some(path) = turn_pass_file_env {
        files::read_trimmed(Path::new(path), MAX_SECRET_FILE_BYTES)
            .ok()
            .and_then(Secret::new)
    } else {
        file.turn_pass.as_deref().and_then(Secret::new)
    };

    let wayland_experimental_enabled =
        match (env.get(ENV_WAYLAND_EXP), file.wayland_experimental_enabled) {
            (None, Some(v)) => v,
            _ => env.bool_or(ENV_WAYLAND_EXP, false),
        };
    let wayland_pipewire_node_id = match (
        env.get(ENV_WAYLAND_NODE),
        file.wayland_pipewire_node_id.as_deref(),
    ) {
        (None, Some(v)) => v.to_owned(),
        (Some(v), _) => v.to_owned(),
        _ => String::new(),
    };
    let raw_backend = match (
        env.get(ENV_WAYLAND_INPUT),
        file.wayland_input_backend.as_deref(),
    ) {
        (None, Some(v)) => v.to_ascii_lowercase(),
        (Some(v), _) => v.to_ascii_lowercase(),
        _ => DEFAULT_WAYLAND_INPUT_BACKEND.to_owned(),
    };
    let wayland_input_backend = match raw_backend.as_str() {
        "auto" | "none" | "ydotool" => raw_backend,
        _ => DEFAULT_WAYLAND_INPUT_BACKEND.to_owned(),
    };
    let capture_fps = match (env.get(ENV_CAPTURE_FPS), file.capture_fps) {
        (None, Some(v)) if (MIN_CAPTURE_FPS..=MAX_CAPTURE_FPS).contains(&v) => v,
        (Some(raw), _) => raw
            .parse::<u32>()
            .ok()
            .filter(|v| (MIN_CAPTURE_FPS..=MAX_CAPTURE_FPS).contains(v))
            .unwrap_or(DEFAULT_CAPTURE_FPS),
        _ => DEFAULT_CAPTURE_FPS,
    };

    WebRtcSettings {
        enabled,
        stun_url,
        turn_url,
        turn_user,
        turn_pass,
        wayland_experimental_enabled,
        wayland_pipewire_node_id,
        wayland_input_backend,
        capture_fps,
    }
}
