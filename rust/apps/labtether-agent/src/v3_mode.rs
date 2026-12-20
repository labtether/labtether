//! Unified v3 post-quantum WebSocket agent mode.
//!
//! Activates when v3 Hub environment variables are set, validates transport
//! security (post-quantum TLS strict mode by default, fail-closed non-loopback
//! `ws://`), and drives [`labtether_agent_core::v3_loop::run_v3_agent_loop`]
//! with [`HostHeartbeatProvider`] and [`HostCommandExecutor`].

use std::collections::BTreeMap;
use std::path::Path;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use labtether_agent_config::files::{
    MAX_CA_FILE_BYTES, MAX_SECRET_FILE_BYTES, read_bounded, read_trimmed,
};
use labtether_agent_config::{Environment, LogLevel};
use labtether_agent_core::v3_loop::{V3AgentLoopConfig, V3HeartbeatProvider, run_v3_agent_loop};
use labtether_agent_core::ws_transport::WsTransportConfig;
use labtether_agent_platform::PLATFORM;
use labtether_protocol::{HeartbeatData, canonical_enrollment_asset_id};
use tokio::sync::watch;

use crate::v3_exec::HostCommandExecutor;
use crate::v3_url::{V3_AGENT_WS_PATH, resolve_ws_url};

const DEFAULT_ASSET_ID: &str = "agent-node";
const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const DEFAULT_HEARTBEAT_INTERVAL_SECS: u64 = 15;
const MIN_HEARTBEAT_INTERVAL_SECS: u64 = 1;
const MAX_HEARTBEAT_INTERVAL_SECS: u64 = 300;

/// Validated runtime settings for v3 Hub WebSocket mode.
#[derive(Clone, Debug)]
pub struct V3RuntimeConfig {
    pub transport: WsTransportConfig,
    pub heartbeat_interval: Duration,
    pub version: String,
    pub log_level: LogLevel,
}

/// Inspects process environment variables and returns `Ok(Some(cfg))` when v3
/// Hub mode is requested, `Ok(None)` when legacy mode should run, or `Err` on
/// invalid or insecure v3 configuration.
pub fn v3_config_from_env(
    hostname: &str,
    version: &str,
) -> Result<Option<V3RuntimeConfig>, String> {
    let env = Environment::from_process();
    v3_config_from(&env, hostname, version)
}

fn v3_config_from(
    env: &Environment,
    hostname: &str,
    version: &str,
) -> Result<Option<V3RuntimeConfig>, String> {
    if !is_v3_requested(env) {
        return Ok(None);
    }

    let allow_insecure = parse_allow_insecure(env);
    let url = resolve_ws_url(env, allow_insecure)?;
    let agent_token = resolve_agent_token(env)?;
    let strict_pq = resolve_strict_pq(env)?;
    let ca_pem = resolve_ca_pem(env)?;
    let heartbeat_interval = resolve_heartbeat_interval(env)?;
    let clean_hostname = hostname.trim().to_owned();
    let asset_id = resolve_asset_id(env, &clean_hostname);
    let log_level = env
        .get("LABTETHER_LOG_LEVEL")
        .and_then(LogLevel::parse)
        .unwrap_or(LogLevel::Info);

    Ok(Some(V3RuntimeConfig {
        transport: WsTransportConfig {
            url,
            agent_token,
            asset_id,
            hostname: clean_hostname,
            platform: PLATFORM.to_owned(),
            ca_pem,
            strict_pq,
            connect_timeout: DEFAULT_CONNECT_TIMEOUT,
        },
        heartbeat_interval,
        version: version.trim().to_owned(),
        log_level,
    }))
}

fn is_v3_requested(env: &Environment) -> bool {
    env.get("LABTETHER_AGENT_TOKEN").is_some()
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

fn resolve_agent_token(env: &Environment) -> Result<String, String> {
    let token = if let Some(raw) = env.get("LABTETHER_AGENT_TOKEN") {
        raw.to_owned()
    } else if let Some(path) = env.get("LABTETHER_AGENT_TOKEN_FILE") {
        read_trimmed(Path::new(path), MAX_SECRET_FILE_BYTES)
            .map_err(|err| format!("failed to read LABTETHER_AGENT_TOKEN_FILE {path}: {err}"))?
    } else {
        return Err(
            "missing agent token: set LABTETHER_AGENT_TOKEN or LABTETHER_AGENT_TOKEN_FILE"
                .to_owned(),
        );
    };
    if token.is_empty() {
        return Err("agent token must not be empty".to_owned());
    }
    if token.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return Err("agent token must not contain control characters".to_owned());
    }
    Ok(token)
}

fn resolve_asset_id(env: &Environment, hostname: &str) -> String {
    env.get("LABTETHER_ASSET_ID")
        .or_else(|| env.get("AGENT_ASSET_ID"))
        .map(canonical_enrollment_asset_id)
        .filter(|id| !id.is_empty())
        .or_else(|| {
            let clean = canonical_enrollment_asset_id(hostname);
            (!clean.is_empty()).then_some(clean)
        })
        .unwrap_or_else(|| DEFAULT_ASSET_ID.to_owned())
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
}

impl HostHeartbeatProvider {
    pub fn new(asset_id: String, hostname: String, platform: String, version: String) -> Self {
        Self {
            asset_id,
            hostname,
            platform,
            version,
        }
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

        HeartbeatData {
            asset_id: self.asset_id.clone(),
            r#type: "host".to_owned(),
            name,
            source: "agent".to_owned(),
            status: "online".to_owned(),
            platform: self.platform.clone(),
            metadata,
            capabilities: vec!["heartbeat".to_owned(), "exec".to_owned()],
            ..Default::default()
        }
    }
}

/// Runs the v3 post-quantum WebSocket agent loop until `shutdown` signals true.
pub async fn run_v3(cfg: V3RuntimeConfig, shutdown: watch::Receiver<bool>) -> ExitCode {
    log::info!(
        "labtether-agent-rs {} starting in v3 mode asset_id={} platform={} url={} strict_pq={}",
        cfg.version,
        cfg.transport.asset_id,
        cfg.transport.platform,
        cfg.transport.url,
        cfg.transport.strict_pq,
    );

    let heartbeat = Arc::new(HostHeartbeatProvider::new(
        cfg.transport.asset_id.clone(),
        cfg.transport.hostname.clone(),
        cfg.transport.platform.clone(),
        cfg.version.clone(),
    ));
    let executor = Arc::new(HostCommandExecutor::new(
        cfg.transport.hostname.clone(),
        cfg.version.clone(),
    ));
    let loop_cfg = V3AgentLoopConfig {
        transport: cfg.transport,
        heartbeat_interval: cfg.heartbeat_interval,
        max_reconnect_attempts: None,
    };

    let stats = run_v3_agent_loop(loop_cfg, heartbeat, executor, shutdown).await;
    log::info!(
        "labtether-agent-rs v3 loop exited connections={} heartbeats={} commands={} reconnect_errors={}",
        stats.connections,
        stats.heartbeats_sent,
        stats.commands_handled,
        stats.reconnect_errors,
    );
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use labtether_agent_core::v3_loop::V3CommandExecutor;
    use labtether_agent_core::ws_transport::AgentCommandReply;
    use labtether_protocol::CommandRequestData;

    use super::*;

    fn env_from(pairs: &[(&str, &str)]) -> Environment {
        Environment::from_pairs(pairs.iter().copied())
    }

    fn cmd(command: &str) -> CommandRequestData {
        CommandRequestData {
            command: command.to_owned(),
            ..Default::default()
        }
    }

    /// Risk: v3 Hub URL derivation or token loading could misroute connections,
    /// double-append the WebSocket path, or expose the agent bearer token in logs.
    #[test]
    fn url_derivation_activation_and_token_redaction() {
        assert!(
            v3_config_from(&env_from(&[]), "nas01", "3.0.0")
                .unwrap()
                .is_none()
        );

        let env = env_from(&[
            ("LABTETHER_AGENT_TOKEN", "tok-example-secret"),
            ("LABTETHER_HUB_URL", "https://hub.example.test"),
            ("LABTETHER_HEARTBEAT_INTERVAL_SECS", "999"),
        ]);
        let cfg = v3_config_from(&env, "NAS 01", "3.0.0").unwrap().unwrap();
        assert_eq!(cfg.transport.url, "wss://hub.example.test/api/v2/agents/ws");
        assert_eq!(cfg.transport.asset_id, "nas-01");
        assert_eq!(cfg.transport.platform, PLATFORM);
        assert!(cfg.transport.strict_pq);
        assert_eq!(cfg.heartbeat_interval, Duration::from_secs(300));
        let rendered = format!("{cfg:?}");
        assert!(!rendered.contains("tok-example-secret") && rendered.contains("[redacted]"));

        let already_path = env_from(&[
            ("LABTETHER_AGENT_PROTOCOL", "V3"),
            ("LABTETHER_AGENT_TOKEN", "tok-example-secret"),
            (
                "LABTETHER_API_BASE_URL",
                "https://hub.example.test:8443/api/v2/agents/ws/",
            ),
            ("LABTETHER_HEARTBEAT_INTERVAL_SECS", "0"),
        ]);
        let cfg = v3_config_from(&already_path, "", "3.0.0").unwrap().unwrap();
        assert_eq!(
            cfg.transport.url,
            "wss://hub.example.test:8443/api/v2/agents/ws"
        );
        assert_eq!(cfg.transport.asset_id, DEFAULT_ASSET_ID);
        assert_eq!(cfg.heartbeat_interval, Duration::from_secs(1));

        let token_path = std::env::temp_dir().join(format!("lt-v3-tok-{}.txt", std::process::id()));
        std::fs::write(&token_path, "  tok-from-file \n").unwrap();
        let ws_env = env_from(&[
            (
                "LABTETHER_WS_URL",
                "wss://hub.example.test/api/v2/agents/ws",
            ),
            ("LABTETHER_HUB_URL", "https://ignored.example.test"),
            ("LABTETHER_AGENT_TOKEN_FILE", token_path.to_str().unwrap()),
            ("LABTETHER_ASSET_ID", "Edge-Node_02"),
        ]);
        let cfg = v3_config_from(&ws_env, "nas01", "3.0.0").unwrap().unwrap();
        let _ = std::fs::remove_file(&token_path);
        assert_eq!(cfg.transport.agent_token, "tok-from-file");
        assert_eq!(cfg.transport.asset_id, "edge-node_02");
        assert_eq!(cfg.heartbeat_interval, Duration::from_secs(15));
    }

    /// Risk: non-loopback `ws://` could silently transmit the bearer token and
    /// commands in cleartext unless explicitly opted in.
    #[test]
    fn non_loopback_ws_rejected_by_default_and_loopback_allowed() {
        for bad_url in [
            "ws://hub.example.test/api/v2/agents/ws",
            "ws://192.0.2.10:8080/api/v2/agents/ws",
            "ws://localhost.example.test/api/v2/agents/ws",
            "wss://user:pass@hub.example.test/api/v2/agents/ws",
        ] {
            let env = env_from(&[
                ("LABTETHER_AGENT_TOKEN", "tok-example"),
                ("LABTETHER_WS_URL", bad_url),
            ]);
            assert!(
                v3_config_from(&env, "nas01", "3.0.0").is_err(),
                "expected rejection for {bad_url}"
            );
        }
        let remote_http = env_from(&[
            ("LABTETHER_AGENT_TOKEN", "tok-example"),
            ("LABTETHER_HUB_URL", "http://hub.example.test:8080"),
        ]);
        assert!(v3_config_from(&remote_http, "nas01", "3.0.0").is_err());

        for loopback in [
            "ws://127.0.0.1:8080/api/v2/agents/ws",
            "ws://[::1]:8080/api/v2/agents/ws",
            "ws://localhost:8080/api/v2/agents/ws",
        ] {
            let env = env_from(&[
                ("LABTETHER_AGENT_TOKEN", "tok-example"),
                ("LABTETHER_WS_URL", loopback),
            ]);
            let cfg = v3_config_from(&env, "nas01", "3.0.0").unwrap().unwrap();
            assert_eq!(cfg.transport.url, loopback);
        }
        for allow_val in ["true", "TRUE", "1"] {
            let env = env_from(&[
                ("LABTETHER_AGENT_TOKEN", "tok-example"),
                ("LABTETHER_WS_URL", "ws://hub.example.test/api/v2/agents/ws"),
                ("LABTETHER_ALLOW_INSECURE_TRANSPORT", allow_val),
            ]);
            assert!(v3_config_from(&env, "nas01", "3.0.0").unwrap().is_some());
        }
    }

    /// Risk: post-quantum TLS strict mode could silently disable on typos or
    /// fail to honor an explicit `false`/`0` override.
    #[test]
    fn strict_pq_defaults_true_respects_false_and_rejects_invalid() {
        let load = |pq: Option<&str>| {
            let mut pairs = vec![
                ("LABTETHER_AGENT_TOKEN", "tok-example"),
                ("LABTETHER_HUB_URL", "https://hub.example.test"),
            ];
            if let Some(val) = pq {
                pairs.push(("LABTETHER_TLS_STRICT_PQ", val));
            }
            v3_config_from(&env_from(&pairs), "nas01", "3.0.0")
        };
        assert!(load(None).unwrap().unwrap().transport.strict_pq);
        assert!(load(Some("true")).unwrap().unwrap().transport.strict_pq);
        assert!(load(Some("1")).unwrap().unwrap().transport.strict_pq);
        assert!(!load(Some("false")).unwrap().unwrap().transport.strict_pq);
        assert!(!load(Some("0")).unwrap().unwrap().transport.strict_pq);
        assert!(!load(Some("FALSE")).unwrap().unwrap().transport.strict_pq);
        assert!(load(Some("maybe")).is_err());
        assert!(load(Some("off")).is_err());
    }

    /// Risk: heartbeat provider could omit host identity, platform, or v3
    /// capabilities needed by the Hub fleet registry.
    #[test]
    fn heartbeat_provider_populates_host_metadata() {
        let provider = HostHeartbeatProvider::new(
            "nas01".to_owned(),
            "nas01.local".to_owned(),
            PLATFORM.to_owned(),
            "3.0.0".to_owned(),
        );
        let hb = provider.sample();
        assert_eq!(hb.asset_id, "nas01");
        assert_eq!(hb.name, "nas01.local");
        assert_eq!(hb.status, "online");
        assert_eq!(hb.platform, PLATFORM);
        assert_eq!(hb.capabilities, vec!["heartbeat", "exec"]);
        assert_eq!(
            hb.metadata.get("version").map(String::as_str),
            Some("3.0.0")
        );
        assert_eq!(
            hb.metadata.get("platform").map(String::as_str),
            Some(PLATFORM)
        );
    }

    /// Risk: command executor could allow arbitrary shell commands or injection
    /// payloads instead of enforcing the read-only diagnostic allowlist.
    #[test]
    fn command_executor_allows_safe_diagnostics_and_rejects_injection() {
        let exec = HostCommandExecutor::new("nas01".to_owned(), "3.0.0-test".to_owned());
        assert_eq!(
            exec.execute(cmd("version")),
            AgentCommandReply {
                status: "ok".to_owned(),
                output: "labtether-agent-rs 3.0.0-test".to_owned(),
                exit_code: Some(0),
            }
        );
        assert_eq!(
            exec.execute(cmd("hostname")),
            AgentCommandReply {
                status: "ok".to_owned(),
                output: "nas01".to_owned(),
                exit_code: Some(0),
            }
        );
        assert_eq!(
            exec.execute(cmd("echo ok")),
            AgentCommandReply {
                status: "ok".to_owned(),
                output: "ok".to_owned(),
                exit_code: Some(0),
            }
        );
        let rejected = AgentCommandReply {
            status: "rejected".to_owned(),
            output: "command not permitted by agent policy".to_owned(),
            exit_code: Some(126),
        };
        for bad in [
            "",
            "   ",
            "rm -rf /",
            "echo ok; id",
            "echo ok && id",
            "echo ok | cat /etc/passwd",
            "echo $(id)",
            "echo `id`",
            "echo ok\nid",
            "sh -c whoami",
            "cmd /c whoami",
            "hostname evil.example",
            "version --extra",
            "uname --bad",
        ] {
            assert_eq!(
                exec.execute(cmd(bad)),
                rejected,
                "expected policy rejection for {bad:?}"
            );
        }
    }
}
