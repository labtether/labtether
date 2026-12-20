//! Runtime settings capability (`agent.settings.apply` and
//! `agent.settings.state`), ported from Go's `settings_ws_handler.go`,
//! `settings_runtime.go`, `settings_protocol.go`, and `settings_restart.go`.

mod restart;

#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use labtether_agent_config::agent_settings::{
    KEY_CAPTURE_FPS, KEY_COLLECT_INTERVAL_SEC, KEY_DOCKER_DISCOVERY_INTERVAL_SEC,
    KEY_DOCKER_ENABLED, KEY_DOCKER_ENDPOINT, KEY_FILES_ROOT_MODE, KEY_HEARTBEAT_INTERVAL_SEC,
    KEY_LOG_LEVEL, KEY_SERVICES_DOCKER_ENABLED, KEY_SERVICES_LAN_SCAN_CIDRS,
    KEY_SERVICES_LAN_SCAN_ENABLED, KEY_SERVICES_LAN_SCAN_MAX_HOSTS, KEY_SERVICES_LAN_SCAN_PORTS,
    KEY_SERVICES_PORT_SCAN_ENABLED, KEY_SERVICES_PORT_SCAN_INCLUDE_LISTENING,
    KEY_SERVICES_PORT_SCAN_PORTS, KEY_SERVICES_PROXY_CADDY_ENABLED, KEY_SERVICES_PROXY_ENABLED,
    KEY_SERVICES_PROXY_NPM_ENABLED, KEY_SERVICES_PROXY_TRAEFIK_ENABLED, KEY_WEBRTC_ENABLED,
    KEY_WEBRTC_STUN_URL, KEY_WEBRTC_TURN_PASS, KEY_WEBRTC_TURN_URL, KEY_WEBRTC_TURN_USER,
    KEY_WEBRTC_WAYLAND_EXPERIMENTAL_ENABLED, KEY_WEBRTC_WAYLAND_INPUT_BACKEND,
    KEY_WEBRTC_WAYLAND_PIPEWIRE_NODE_ID, RESTART_SETTING_KEYS, definition_by_key,
    normalize_value_with_outbound, redact_sensitive, utc_rfc3339_nano_now, utc_rfc3339_now,
    values_from_settings,
};
use labtether_agent_config::web_lan_scan::normalize_cidr_list;
use labtether_agent_config::web_services::normalize_port_list;
use labtether_agent_config::{DockerMode, LogLevel, Secret, Settings, settings_file};
use labtether_agent_core::{Features, IntervalControl, ReplySink, RequestContext, fsutil};
use labtether_agent_security::Outbound;
use labtether_protocol::{
    AgentSettingsAppliedData, AgentSettingsApplyData, AgentSettingsStateData,
    MSG_AGENT_SETTINGS_APPLIED, MSG_AGENT_SETTINGS_APPLY, MSG_AGENT_SETTINGS_STATE, Message,
};

use crate::Commands;
use crate::files::FileManager;

use self::restart::{DEFAULT_RESTART_DELAY, RestartFn};

struct SettingsRuntime {
    settings: Mutex<Settings>,
    running_restart_values: BTreeMap<String, String>,
    file_manager: Option<FileManager>,
    outbound: Outbound,
    restart: Option<RestartFn>,
    restart_delay: Duration,
}

impl SettingsRuntime {
    fn new(
        settings: &Settings,
        file_manager: Option<FileManager>,
        restart: Option<RestartFn>,
        restart_delay: Duration,
    ) -> Self {
        let all = values_from_settings(settings);
        let running_restart_values = RESTART_SETTING_KEYS
            .iter()
            .filter_map(|&k| all.get(k).map(|v| (k.to_owned(), v.clone())))
            .collect();
        Self {
            settings: Mutex::new(settings.clone()),
            running_restart_values,
            file_manager,
            outbound: Outbound::new(&settings.outbound),
            restart,
            restart_delay,
        }
    }

    fn reported_values(&self, intervals: Option<&IntervalControl>) -> BTreeMap<String, String> {
        let cfg = self
            .settings
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        let mut values = values_from_settings(&cfg);
        // Saved restart-only settings are not active yet; keep reporting what
        // the running components started with until the service restarts.
        for (key, value) in &self.running_restart_values {
            values.insert(key.clone(), value.clone());
        }
        if let Some(ctrl) = intervals {
            values.insert(
                KEY_COLLECT_INTERVAL_SEC.to_owned(),
                ctrl.effective_collect_sec().to_string(),
            );
            values.insert(
                KEY_HEARTBEAT_INTERVAL_SEC.to_owned(),
                ctrl.effective_heartbeat_sec().to_string(),
            );
        }
        values
    }

    fn allow_remote_overrides(&self) -> bool {
        self.settings
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .allow_remote_overrides
    }

    fn send_state(&self, ctx: &RequestContext, sink: &dyn ReplySink, revision: &str) {
        if sink.is_closed() {
            return;
        }
        let payload = AgentSettingsStateData {
            revision: revision.to_owned(),
            values: redact_sensitive(&self.reported_values(ctx.intervals.as_deref())),
            fingerprint: ctx.fingerprint.clone(),
            allow_remote_overrides: self.allow_remote_overrides(),
            reported_at: utc_rfc3339_now(),
        };
        match Message::with_data(MSG_AGENT_SETTINGS_STATE, "", &payload) {
            Ok(msg) => {
                if let Err(err) = sink.send(&msg) {
                    log::warn!("failed to send agent.settings.state: {err}");
                }
            }
            Err(err) => log::warn!("failed to marshal agent.settings.state: {err}"),
        }
    }

    fn send_applied(&self, sink: &dyn ReplySink, response: &AgentSettingsAppliedData) {
        match Message::with_data(MSG_AGENT_SETTINGS_APPLIED, "", response) {
            Ok(msg) => {
                if let Err(err) = sink.send(&msg) {
                    log::warn!("failed to send agent.settings.applied: {err}");
                }
            }
            Err(err) => log::warn!("failed to marshal agent.settings.applied: {err}"),
        }
    }

    fn handle_apply(&self, message: &Message, ctx: &RequestContext, sink: &dyn ReplySink) {
        let req: AgentSettingsApplyData = match message.decode() {
            Ok(req) => req,
            Err(err) => {
                log::warn!("invalid agent.settings.apply: {err}");
                return;
            }
        };
        let mut response = AgentSettingsAppliedData {
            request_id: req.request_id.clone(),
            revision: req.revision.clone(),
            applied: false,
            restart_required: false,
            error: String::new(),
            applied_values: BTreeMap::new(),
            fingerprint: ctx.fingerprint.clone(),
            applied_at: String::new(),
        };

        if !self.allow_remote_overrides() {
            response.error = "remote overrides are disabled on this agent".to_owned();
            self.send_applied(sink, &response);
            self.send_state(ctx, sink, &req.revision);
            return;
        }

        let expected_fp = req.expected_fingerprint.trim();
        if !ctx.fingerprint.is_empty()
            && !expected_fp.is_empty()
            && !expected_fp.eq_ignore_ascii_case(&ctx.fingerprint)
        {
            response.error = "fingerprint mismatch for settings apply".to_owned();
            self.send_applied(sink, &response);
            self.send_state(ctx, sink, &req.revision);
            return;
        }

        match self.apply_values(&req.values, ctx.intervals.as_deref()) {
            Ok((applied, restart_required)) => {
                response.applied = true;
                response.restart_required = restart_required;
                response.applied_values = redact_sensitive(&applied);
                response.applied_at = utc_rfc3339_now();
                self.send_applied(sink, &response);
                self.send_state(ctx, sink, &req.revision);
                if restart_required {
                    self.restart_for_settings();
                }
            }
            Err(err) => {
                response.error = err;
                self.send_applied(sink, &response);
                self.send_state(ctx, sink, &req.revision);
            }
        }
    }

    fn apply_values(
        &self,
        incoming: &BTreeMap<String, String>,
        intervals: Option<&IntervalControl>,
    ) -> Result<(BTreeMap<String, String>, bool), String> {
        let outbound_check = |raw: &str| self.outbound.validate_url(raw);
        let mut validated = Vec::with_capacity(incoming.len());
        let mut kept = Vec::new();

        {
            let cfg = self
                .settings
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            for (key, raw) in incoming {
                let def =
                    definition_by_key(key).ok_or_else(|| format!("unknown setting key: {key}"))?;
                if def.local_only {
                    return Err(format!("setting {key} is local-only"));
                }
                if cfg.setting_pinned(def.key) {
                    kept.push(def.key);
                    continue;
                }
                let normalized =
                    normalize_value_with_outbound(def.key, raw, Some(&outbound_check))?;
                validated.push((def.key, normalized));
            }
        }

        let mut applied = BTreeMap::new();
        let mut new_collect: Option<i64> = None;
        let mut new_heartbeat: Option<i64> = None;
        let mut new_files_root: Option<String> = None;
        let mut new_log_level: Option<LogLevel> = None;

        let (settings_path, restart_required) = {
            let mut cfg = self
                .settings
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            for (key, normalized) in validated {
                apply_single_setting(
                    &mut cfg,
                    key,
                    &normalized,
                    &mut new_collect,
                    &mut new_heartbeat,
                    &mut new_files_root,
                    &mut new_log_level,
                );
                applied.insert(key.to_owned(), normalized);
            }
            let pending = self.pending_restart_settings_locked(&cfg);
            (cfg.settings_file.clone(), !pending.is_empty())
        };

        if let Some(mode) = new_files_root
            && let Some(mgr) = self.file_manager.as_ref()
        {
            mgr.set_root_mode(&mode);
        }
        if let Some(level) = new_log_level {
            set_global_log_level(level);
        }
        if !kept.is_empty() {
            kept.sort_unstable();
            log::info!(
                "agent settings: kept install-time values for {}; the Hub's values for these were not applied",
                kept.join(", ")
            );
        }
        if applied.is_empty() {
            return Ok((applied, restart_required));
        }

        if let Ok(mut file_values) = settings_file::load_raw_map(&settings_path) {
            for (key, value) in &applied {
                file_values.insert(key.clone(), value.clone());
            }
            let bytes = settings_file::encode_settings_file(&file_values, Some(&outbound_check))?;
            fsutil::write_atomic(&settings_path, &bytes, fsutil::PRIVATE)
                .map_err(|err| err.to_string())?;
        }

        if (new_collect.is_some() || new_heartbeat.is_some())
            && let Some(ctrl) = intervals
        {
            ctrl.set_from_settings(new_collect, new_heartbeat);
        }

        Ok((applied, restart_required))
    }

    fn pending_restart_settings_locked(&self, cfg: &Settings) -> BTreeMap<String, String> {
        let saved = values_from_settings(cfg);
        let mut pending = BTreeMap::new();
        for (key, running) in &self.running_restart_values {
            if let Some(val) = saved.get(key)
                && val != running
            {
                pending.insert(key.clone(), val.clone());
            }
        }
        pending
    }

    fn restart_for_settings(&self) {
        let (pending, settings_path) = {
            let cfg = self
                .settings
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            (
                self.pending_restart_settings_locked(&cfg),
                cfg.settings_file.clone(),
            )
        };
        restart::trigger_restart_for_settings(
            &settings_path,
            &pending,
            self.restart.as_ref(),
            self.restart_delay,
        );
    }
}

fn apply_single_setting(
    cfg: &mut Settings,
    key: &str,
    normalized: &str,
    new_collect: &mut Option<i64>,
    new_heartbeat: &mut Option<i64>,
    new_files_root: &mut Option<String>,
    new_log_level: &mut Option<LogLevel>,
) {
    match key {
        KEY_COLLECT_INTERVAL_SEC => {
            if let Ok(secs) = normalized.parse::<i64>() {
                cfg.collect_interval = Duration::from_secs(secs.max(0) as u64);
                *new_collect = Some(secs);
            }
        }
        KEY_HEARTBEAT_INTERVAL_SEC => {
            if let Ok(secs) = normalized.parse::<i64>() {
                cfg.heartbeat_interval = Duration::from_secs(secs.max(0) as u64);
                *new_heartbeat = Some(secs);
            }
        }
        KEY_DOCKER_ENABLED => cfg.docker.mode = DockerMode::parse(normalized),
        KEY_DOCKER_ENDPOINT => cfg.docker.endpoint = normalized.to_owned(),
        KEY_DOCKER_DISCOVERY_INTERVAL_SEC => {
            if let Ok(secs) = normalized.parse::<u64>() {
                cfg.docker.discovery_interval = Duration::from_secs(secs);
            }
        }
        KEY_SERVICES_DOCKER_ENABLED => cfg.web_services.docker_enabled = normalized == "true",
        KEY_SERVICES_PROXY_ENABLED => cfg.web_services.proxy.enabled = normalized == "true",
        KEY_SERVICES_PROXY_TRAEFIK_ENABLED => cfg.web_services.proxy.traefik = normalized == "true",
        KEY_SERVICES_PROXY_CADDY_ENABLED => cfg.web_services.proxy.caddy = normalized == "true",
        KEY_SERVICES_PROXY_NPM_ENABLED => cfg.web_services.proxy.npm = normalized == "true",
        KEY_SERVICES_PORT_SCAN_ENABLED => cfg.web_services.port_scan.enabled = normalized == "true",
        KEY_SERVICES_PORT_SCAN_INCLUDE_LISTENING => {
            cfg.web_services.port_scan.include_listening = normalized == "true";
        }
        KEY_SERVICES_PORT_SCAN_PORTS => {
            cfg.web_services.port_scan.ports = normalize_port_list(normalized).unwrap_or_default();
        }
        KEY_SERVICES_LAN_SCAN_ENABLED => cfg.web_services.lan_scan.enabled = normalized == "true",
        KEY_SERVICES_LAN_SCAN_CIDRS => {
            cfg.web_services.lan_scan.cidrs = normalize_cidr_list(normalized).unwrap_or_default();
        }
        KEY_SERVICES_LAN_SCAN_PORTS => {
            cfg.web_services.lan_scan.ports = normalize_port_list(normalized).unwrap_or_default();
        }
        KEY_SERVICES_LAN_SCAN_MAX_HOSTS => {
            if let Ok(max_hosts) = normalized.parse::<usize>() {
                cfg.web_services.lan_scan.max_hosts = max_hosts;
            }
        }
        KEY_FILES_ROOT_MODE => {
            if !cfg.files_root_mode.eq_ignore_ascii_case(normalized) {
                cfg.files_root_mode = normalized.to_owned();
                *new_files_root = Some(normalized.to_owned());
            }
        }
        KEY_WEBRTC_ENABLED => cfg.webrtc.enabled = normalized == "true",
        KEY_WEBRTC_STUN_URL => cfg.webrtc.stun_url = normalized.to_owned(),
        KEY_WEBRTC_TURN_URL => cfg.webrtc.turn_url = normalized.to_owned(),
        KEY_WEBRTC_TURN_USER => cfg.webrtc.turn_user = normalized.to_owned(),
        KEY_WEBRTC_TURN_PASS => cfg.webrtc.turn_pass = Secret::new(normalized),
        KEY_WEBRTC_WAYLAND_EXPERIMENTAL_ENABLED => {
            cfg.webrtc.wayland_experimental_enabled = normalized == "true";
        }
        KEY_WEBRTC_WAYLAND_PIPEWIRE_NODE_ID => {
            cfg.webrtc.wayland_pipewire_node_id = normalized.to_owned();
        }
        KEY_WEBRTC_WAYLAND_INPUT_BACKEND => {
            cfg.webrtc.wayland_input_backend = normalized.to_owned();
        }
        KEY_CAPTURE_FPS => {
            if let Ok(fps) = normalized.parse::<u32>() {
                cfg.webrtc.capture_fps = fps;
            }
        }
        KEY_LOG_LEVEL => {
            if let Some(level) = LogLevel::parse(normalized) {
                cfg.log_level = level;
                *new_log_level = Some(level);
            }
        }
        _ => {}
    }
}

fn set_global_log_level(level: LogLevel) {
    let filter = match level {
        LogLevel::Error => log::LevelFilter::Error,
        LogLevel::Warn => log::LevelFilter::Warn,
        LogLevel::Info => log::LevelFilter::Info,
        LogLevel::Debug => log::LevelFilter::Debug,
    };
    log::set_max_level(filter);
}

/// Registers `agent.settings.apply` (`cap_settings=apply`) and the on-connect
/// `agent.settings.state` publisher.
pub fn register(
    features: &mut Features,
    settings: &Settings,
    commands: &Commands,
    file_manager: FileManager,
) {
    let restart = restart::service_manager_restart(settings, commands);
    let runtime = Arc::new(SettingsRuntime::new(
        settings,
        Some(file_manager),
        restart,
        DEFAULT_RESTART_DELAY,
    ));

    let apply_rt = Arc::clone(&runtime);
    features.on_stream_message(MSG_AGENT_SETTINGS_APPLY, move |msg, ctx, sink| {
        apply_rt.handle_apply(msg, ctx, sink);
    });

    let connect_rt = Arc::clone(&runtime);
    features.on_connect(move |ctx, sink| {
        let rev = utc_rfc3339_nano_now();
        connect_rt.send_state(ctx, sink, &rev);
    });
}
