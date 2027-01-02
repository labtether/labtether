//! Unified v3 post-quantum WebSocket agent mode.
//!
//! Activates when v3 Hub environment variables are set, validates transport
//! security (post-quantum TLS strict mode by default, fail-closed non-loopback
//! `ws://`), and drives [`labtether_agent_core::v3_loop::run_v3_agent_loop`]
//! with [`HostHeartbeatProvider`] and [`HostCommandExecutor`].

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::{Duration, Instant};

use labtether_agent_capabilities::DeviceCommands;
use labtether_agent_config::files::{
    MAX_CA_FILE_BYTES, MAX_SECRET_FILE_BYTES, read_bounded, read_trimmed,
};
use labtether_agent_config::{Environment, LogLevel};
use labtether_agent_core::remote_view::{OwnScreen, RemoteView, screen_server};
use labtether_agent_core::v3_loop::{
    DeviceAccess, V3AgentLoopConfig, V3HeartbeatProvider, V3StackService, run_v3_agent_loop,
    watch_stacks,
};
use labtether_agent_core::ws_transport::WsTransportConfig;
use labtether_agent_platform::PLATFORM;
use labtether_agent_platform::own_status::Screen;
use labtether_protocol::{HeartbeatData, STACKS_CAPABILITY, canonical_enrollment_asset_id};
use tokio::sync::{mpsc, watch};

use crate::v3_actions::HubActions;
use crate::v3_exec::HostCommandExecutor;
use crate::v3_metrics::Measurements;
use crate::v3_status::{self, StatusFile};
use crate::v3_update::AgentUpdates;
use crate::v3_url::{V3_AGENT_WS_PATH, resolve_ws_url};

const NO_TOKEN: &str = "No token. Run: labtether-agent-rs settings wizard";
const DEFAULT_ASSET_ID: &str = "agent-node";
const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const DEFAULT_HEARTBEAT_INTERVAL_SECS: u64 = 15;
const MIN_HEARTBEAT_INTERVAL_SECS: u64 = 1;
const MAX_HEARTBEAT_INTERVAL_SECS: u64 = 300;

/// Validated runtime settings for v3 Hub WebSocket mode.
#[derive(Clone, Debug)]
pub struct V3RuntimeConfig {
    pub transport: WsTransportConfig,
    pub access: DeviceAccess,
    pub heartbeat_interval: Duration,
    pub version: String,
    pub log_level: LogLevel,
    /// `LABTETHER_REMOTE_VIEW`: `off`, `ask` or `on`. The agent shows the screen itself.
    pub own_screen: Option<String>,
    /// `LABTETHER_REMOTE_VIEW_VNC`: the VNC server on this device that shows its screen.
    pub screen_server: Option<String>,
}

/// Inspects the settings in `env` and returns `Ok(Some(cfg))` when v3
/// Hub mode is requested, `Ok(None)` when legacy mode should run, or `Err` on
/// invalid or insecure v3 configuration.
pub fn v3_config_from(
    env: &Environment,
    hostname: &str,
    version: &str,
) -> Result<Option<V3RuntimeConfig>, String> {
    if !is_v3_requested(env) {
        return Ok(None);
    }

    let allow_insecure = parse_allow_insecure(env);
    let url = resolve_ws_url(env, allow_insecure)?;
    let strict_pq = resolve_strict_pq(env)?;
    let ca_pem = resolve_ca_pem(env)?;
    let heartbeat_interval = resolve_heartbeat_interval(env)?;
    let clean_hostname = hostname.trim().to_owned();
    let named_id = named_asset_id(env);
    let access = resolve_access(env, named_id.as_deref())?;
    let asset_id = named_id
        .or_else(|| access.asset_id().map(str::to_owned))
        .unwrap_or_else(|| asset_id_for_host(&clean_hostname));
    let log_level = env
        .get("LABTETHER_LOG_LEVEL")
        .and_then(LogLevel::parse)
        .unwrap_or(LogLevel::Info);

    Ok(Some(V3RuntimeConfig {
        transport: WsTransportConfig {
            url,
            agent_token: String::new(),
            asset_id,
            hostname: clean_hostname,
            platform: PLATFORM.to_owned(),
            capabilities: Vec::new(),
            ca_pem,
            strict_pq,
            connect_timeout: DEFAULT_CONNECT_TIMEOUT,
        },
        access,
        heartbeat_interval,
        version: version.trim().to_owned(),
        log_level,
        own_screen: env.get("LABTETHER_REMOTE_VIEW").map(str::to_owned),
        screen_server: env.get("LABTETHER_REMOTE_VIEW_VNC").map(str::to_owned),
    }))
}

pub fn is_v3_requested(env: &Environment) -> bool {
    env.get("LABTETHER_AGENT_TOKEN").is_some()
        || env.get("LABTETHER_AGENT_TOKEN_FILE").is_some()
        || env
            .get("LABTETHER_AGENT_PROTOCOL")
            .is_some_and(|v| v.eq_ignore_ascii_case("v3"))
        || env
            .get("LABTETHER_WS_URL")
            .is_some_and(|v| v.contains(V3_AGENT_WS_PATH))
}

fn parse_allow_insecure(env: &Environment) -> bool {
    env.get("LABTETHER_ALLOW_INSECURE_TRANSPORT")
        .is_some_and(|raw| raw == "1" || raw.eq_ignore_ascii_case("true"))
}

/// The token in the settings, and the credential the Hub gave this device
/// when it joined. The token file is gone once the credential works.
fn resolve_access(env: &Environment, asset_id: Option<&str>) -> Result<DeviceAccess, String> {
    let (token, token_file) = if let Some(raw) = env.get("LABTETHER_AGENT_TOKEN") {
        (raw.to_owned(), None)
    } else if let Some(path) = env.get("LABTETHER_AGENT_TOKEN_FILE").map(PathBuf::from) {
        if path.exists() {
            let token = read_trimmed(&path, MAX_SECRET_FILE_BYTES).map_err(|err| {
                format!(
                    "failed to read LABTETHER_AGENT_TOKEN_FILE {}: {err}",
                    path.display()
                )
            })?;
            (token, Some(path))
        } else {
            (String::new(), None)
        }
    } else {
        (String::new(), None)
    };
    if token.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return Err("agent token must not contain control characters".to_owned());
    }
    let access = DeviceAccess::load(token, token_file, v3_status::credential_path(env), asset_id)?;
    if access.is_empty() {
        return Err(NO_TOKEN.to_owned());
    }
    Ok(access)
}

fn named_asset_id(env: &Environment) -> Option<String> {
    env.get("LABTETHER_ASSET_ID")
        .or_else(|| env.get("AGENT_ASSET_ID"))
        .map(canonical_enrollment_asset_id)
        .filter(|id| !id.is_empty())
}

fn asset_id_for_host(hostname: &str) -> String {
    let clean = canonical_enrollment_asset_id(hostname);
    if clean.is_empty() {
        DEFAULT_ASSET_ID.to_owned()
    } else {
        clean
    }
}

fn resolve_strict_pq(env: &Environment) -> Result<bool, String> {
    let Some(raw) = env.get("LABTETHER_TLS_STRICT_PQ") else {
        return Ok(true);
    };
    if raw == "1" || raw.eq_ignore_ascii_case("true") {
        Ok(true)
    } else if raw == "0" || raw.eq_ignore_ascii_case("false") {
        Ok(false)
    } else {
        Err(format!(
            "invalid LABTETHER_TLS_STRICT_PQ value {raw:?}; expected true, false, 1, or 0"
        ))
    }
}

fn resolve_ca_pem(env: &Environment) -> Result<Option<String>, String> {
    let Some(path) = env
        .get("LABTETHER_TLS_CA_FILE")
        .or_else(|| env.get("LABTETHER_CA_CERT"))
    else {
        return Ok(None);
    };
    let bytes = read_bounded(Path::new(path), MAX_CA_FILE_BYTES)
        .map_err(|err| format!("failed to read TLS CA file {path}: {err}"))?;
    let pem = String::from_utf8(bytes)
        .map_err(|_| format!("TLS CA file {path} is not valid UTF-8 PEM"))?;
    if !pem.contains("-----BEGIN CERTIFICATE-----") {
        return Err(format!(
            "TLS CA file {path} does not contain a PEM certificate"
        ));
    }
    Ok(Some(pem))
}

fn resolve_heartbeat_interval(env: &Environment) -> Result<Duration, String> {
    let Some(raw) = env.get("LABTETHER_HEARTBEAT_INTERVAL_SECS") else {
        return Ok(Duration::from_secs(DEFAULT_HEARTBEAT_INTERVAL_SECS));
    };
    let secs = raw.parse::<u64>().map_err(|_| {
        format!("invalid LABTETHER_HEARTBEAT_INTERVAL_SECS value {raw:?}; expected whole seconds")
    })?;
    Ok(Duration::from_secs(secs.clamp(
        MIN_HEARTBEAT_INTERVAL_SECS,
        MAX_HEARTBEAT_INTERVAL_SECS,
    )))
}

/// Supplies live host metadata and capabilities for v3 agent heartbeats.
pub struct HostHeartbeatProvider {
    asset_id: String,
    hostname: String,
    platform: String,
    version: String,
    capabilities: Vec<String>,
    screen: Option<Arc<RemoteView>>,
    measurements: Measurements,
    stacks: Option<Arc<dyn V3StackService>>,
}

impl HostHeartbeatProvider {
    pub fn new(
        transport: &WsTransportConfig,
        version: String,
        screen: Option<Arc<RemoteView>>,
    ) -> Self {
        Self {
            asset_id: transport.asset_id.clone(),
            hostname: transport.hostname.clone(),
            platform: transport.platform.clone(),
            version,
            capabilities: transport.capabilities.clone(),
            screen,
            stacks: None,
            measurements: Measurements::default(),
        }
    }

    pub fn with_stacks(mut self, stacks: Option<Arc<dyn V3StackService>>) -> Self {
        self.stacks = stacks;
        self
    }

    /// The screen is offered only while it can be shown, and stacks only while Docker answers
    /// and Compose is installed.
    fn capabilities(&self) -> Vec<String> {
        let mut capabilities = self.capabilities.clone();
        if let Some(screen) = &self.screen {
            capabilities.extend(screen.capabilities());
        }
        if self.stacks.as_ref().is_some_and(|it| it.is_available()) {
            capabilities.push(STACKS_CAPABILITY.to_owned());
        }
        capabilities
    }
}

impl V3HeartbeatProvider for HostHeartbeatProvider {
    fn sample(&self) -> HeartbeatData {
        let name = if self.hostname.is_empty() {
            self.asset_id.clone()
        } else {
            self.hostname.clone()
        };
        let mut metadata = BTreeMap::new();
        metadata.insert("hostname".to_owned(), name.clone());
        metadata.insert("platform".to_owned(), self.platform.clone());
        metadata.insert("version".to_owned(), self.version.clone());
        metadata.insert("agent_version".to_owned(), self.version.clone());
        metadata.insert("arch".to_owned(), std::env::consts::ARCH.to_owned());
        metadata.insert("protocol".to_owned(), "v3".to_owned());
        // The Hub keeps it, to wake this device when it is off.
        let mac = labtether_agent_platform::primary_mac();
        if !mac.is_empty() {
            metadata.insert("mac_address".to_owned(), mac);
        }
        self.measurements.add_to(&mut metadata, Instant::now());

        HeartbeatData {
            asset_id: self.asset_id.clone(),
            r#type: "host".to_owned(),
            name,
            source: "agent".to_owned(),
            status: "online".to_owned(),
            platform: self.platform.clone(),
            metadata,
            capabilities: self.capabilities(),
            ..Default::default()
        }
    }
}

/// Runs the v3 post-quantum WebSocket agent loop until `shutdown` signals true.
/// `actions` carries out the fixed requests of the Hub, `commands` what people write, and `status` keeps the file
/// `labtether-agent-rs status` reads.
pub async fn run_v3(
    mut cfg: V3RuntimeConfig,
    actions: HubActions,
    commands: DeviceCommands,
    status: StatusFile,
    updates: AgentUpdates,
    shutdown: watch::Receiver<bool>,
) -> ExitCode {
    log::info!(
        "labtether-agent-rs {} starting in v3 mode asset_id={} platform={} url={} strict_pq={}",
        cfg.version,
        cfg.transport.asset_id,
        cfg.transport.platform,
        cfg.transport.url,
        cfg.transport.strict_pq,
    );
    cfg.transport.capabilities = actions.capabilities();
    (cfg.transport.capabilities).extend(updates.capabilities());
    let screen = screen_of(&cfg);
    let stacks = actions.stacks();
    let heartbeat = HostHeartbeatProvider::new(&cfg.transport, cfg.version.clone(), screen.clone())
        .with_stacks(stacks.clone());
    let heartbeat = Arc::new(updates.heartbeat(heartbeat));
    let looking_for_stacks = stacks.map(|stacks| tokio::spawn(watch_stacks(stacks)));
    let executor = HostCommandExecutor::new(commands, actions, screen.clone());
    let executor = Arc::new(updates.commands(executor.with_recount(status.recount())));
    let shown = match &screen {
        Some(screen) => screen.follow(),
        None => watch::channel(Screen::default()).1,
    };
    let looking = screen.map(|screen| tokio::spawn(screen.watch()));
    let (link, events) = mpsc::unbounded_channel();
    let writer = tokio::spawn(status.follow(updates.follow(events), shown));
    let loop_cfg = V3AgentLoopConfig {
        transport: cfg.transport,
        access: cfg.access,
        heartbeat_interval: cfg.heartbeat_interval,
        max_reconnect_attempts: None,
        link: Some(link),
    };

    let stats = run_v3_agent_loop(loop_cfg, heartbeat, executor, shutdown).await;
    let _ = writer.await;
    for looking in [looking, looking_for_stacks].into_iter().flatten() {
        looking.abort();
    }
    log::info!(
        "labtether-agent-rs v3 loop exited connections={} heartbeats={} commands={} reconnect_errors={}",
        stats.connections,
        stats.heartbeats_sent,
        stats.commands_handled,
        stats.reconnect_errors,
    );
    ExitCode::SUCCESS
}

/// A mistake in these settings must not take the device offline.
fn screen_of(cfg: &V3RuntimeConfig) -> Option<Arc<RemoteView>> {
    let wrong = |name: &str, error: String| log::error!("Remote View is off: {name}: {error}");
    let own = OwnScreen::read(cfg.own_screen.as_deref().unwrap_or_default());
    let own = own.unwrap_or_else(|error| {
        wrong("LABTETHER_REMOTE_VIEW", error);
        None
    });
    let server = cfg.screen_server.as_deref().and_then(|setting| {
        let server = screen_server(setting);
        server
            .map_err(|error| wrong("LABTETHER_REMOTE_VIEW_VNC", error))
            .ok()
    });
    (own.is_some() || server.is_some())
        .then(|| Arc::new(RemoteView::new(own, server, cfg.transport.clone())))
}

#[cfg(test)]
mod tests;
