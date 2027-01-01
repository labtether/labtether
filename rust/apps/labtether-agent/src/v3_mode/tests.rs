//! Tests for v3 mode settings, heartbeats and the command allow-list.

use labtether_agent_core::Features;
use labtether_agent_core::v3_loop::V3CommandExecutor;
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
    assert_eq!(cfg.access.secret(), "tok-from-file");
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
    let env = env_from(&[
        ("LABTETHER_AGENT_TOKEN", "tok-example"),
        ("LABTETHER_HUB_URL", "https://hub.example.test"),
        ("LABTETHER_ASSET_ID", "nas01"),
    ]);
    let mut cfg = v3_config_from(&env, "nas01.local", "3.0.0")
        .unwrap()
        .unwrap();
    cfg.transport.capabilities = vec!["heartbeat".to_owned(), "exec".to_owned()];
    let provider = HostHeartbeatProvider::new(&cfg.transport, "3.0.0".to_owned(), None);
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

/// Risk: the Hub runs what the settings of this device do not allow, or reads the access of
/// the device with a command that is allowed.
#[test]
fn the_settings_of_the_device_decide_what_the_hub_may_run() {
    let env = env_from(&[
        ("PATH", "/usr/bin:/bin"),
        ("LABTETHER_AGENT_CONFIG_DIR", "/srv/labtether"),
        ("LABTETHER_AGENT_TOKEN_FILE", "/srv/secrets/join"),
        ("LABTETHER_DEVICE_CREDENTIAL_FILE", "/srv/own/key.json"),
        ("LABTETHER_SHELL_COMMAND_ALLOWLIST_PREFIXES", "cat"),
    ]);
    let host = labtether_agent_config::HostFacts {
        hostname: "nas01".to_owned(),
        version: "3.0.0-test".to_owned(),
    };
    let mut settings = labtether_agent_config::load(&env, &host).unwrap().settings;
    crate::v3_setup::protect_own_files(&mut settings, &env);
    let rules = crate::commands(&settings, &env);
    let file = crate::v3_setup::settings_file(&env);
    let exec = HostCommandExecutor::new(
        DeviceCommands::new(&rules, file.display().to_string()),
        HubActions::with_features(Features::new(), "nas01".to_owned()),
        None,
    );
    for secret in [
        "/srv/labtether/agent.env",
        "/srv/labtether/agent-token",
        "/srv/labtether-2.0/agent.env",
        "/srv/labtether-v3/agent.env",
        "/srv/secrets/join",
        "/srv/own/key.json",
        "/srv/own/key.json.old",
    ] {
        let reply = exec.execute(cmd(&format!("cat {secret}")));
        assert_eq!(reply.status, "rejected", "{secret}");
        let want = format!("Reading {secret} is not allowed here.");
        assert_eq!(reply.output, want);
    }
    let reply = exec.execute(cmd("uptime"));
    assert_eq!(reply.status, "rejected");
    assert!(reply.output.contains(&file.display().to_string()));
    #[cfg(unix)]
    assert_eq!(exec.execute(cmd("cat /nowhere")).exit_code, Some(1));
}
