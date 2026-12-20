//! The web service settings against Go's `LoadConfig` rules. Values are
//! made up.

use std::sync::atomic::{AtomicU32, Ordering};

use super::{Environment, HostFacts, PortScanSettings, WebServiceSettings, load};

fn settings(env: &[(&str, &str)], file: Option<&str>) -> WebServiceSettings {
    // A folder per call: the tests run at once and each removes its own.
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let dir = std::env::temp_dir().join(format!(
        "lt-config-web-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let settings_file = dir.join("agent-config.json");
    if let Some(values) = file {
        let text = format!(r#"{{"version":1,"values":{values}}}"#);
        std::fs::write(&settings_file, text).unwrap();
    }
    let mut pairs = vec![
        (
            "LABTETHER_TOKEN_FILE".to_owned(),
            dir.join("agent-token").display().to_string(),
        ),
        (
            "LABTETHER_AGENT_SETTINGS_FILE".to_owned(),
            settings_file.display().to_string(),
        ),
    ];
    pairs.extend(env.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())));
    let host = HostFacts {
        hostname: "nas01".into(),
        version: "0.1.0".into(),
    };
    let loaded = load(&Environment::from_pairs(pairs), &host)
        .unwrap()
        .settings
        .web_services;
    let _ = std::fs::remove_file(&settings_file);
    let _ = std::fs::remove_dir(&dir);
    loaded
}

fn web(env: &[(&str, &str)], file: Option<&str>) -> (u64, bool) {
    let loaded = settings(env, file);
    (loaded.interval.as_secs(), loaded.docker_enabled)
}

fn scan(env: &[(&str, &str)], file: Option<&str>) -> (bool, bool, Vec<u16>) {
    let PortScanSettings {
        enabled,
        include_listening,
        ports,
    } = settings(env, file).port_scan;
    (enabled, include_listening, ports)
}

// Faults: the report comes at another pace than Go's (not 60 s, not
// 10 min in low-power mode, outside 30 s to 6 h, or Go's duration text
// misread); a value saved in agent-config.json from an earlier Hub push
// replaces the installer's choice in the environment, or is not read at
// all; an unreadable environment value turns the Docker source off where
// Go keeps it on.
#[test]
fn web_service_settings_follow_go() {
    const VAR: &str = "LABTETHER_SERVICES_DISCOVERY_DOCKER_ENABLED";
    const INTERVAL: &str = "LABTETHER_SERVICES_DISCOVERY_INTERVAL";
    let off = Some(r#"{"services_discovery_docker_enabled":" false "}"#);
    assert_eq!(web(&[], None), (60, true));
    assert_eq!(web(&[("LABTETHER_LOW_POWER_MODE", "1")], None), (600, true));
    assert_eq!(web(&[(INTERVAL, "90")], None).0, 90);
    assert_eq!(web(&[(INTERVAL, "2m30s")], None).0, 150);
    assert_eq!(web(&[(INTERVAL, "5")], None).0, 30);
    assert_eq!(web(&[(INTERVAL, "-1")], None).0, 30);
    assert_eq!(web(&[(INTERVAL, "7h")], None).0, 6 * 3600);
    assert_eq!(web(&[(INTERVAL, "soon")], None).0, 60);
    assert_eq!(web(&[], off), (60, false));
    assert_eq!(web(&[(VAR, "TRUE")], off), (60, true));
    assert_eq!(web(&[(VAR, "maybe")], off), (60, true));
    assert_eq!(web(&[(VAR, "0")], None), (60, false));
    let unreadable = Some(r#"{"services_discovery_docker_enabled":"no"}"#);
    assert_eq!(web(&[], unreadable), (60, true));
}

// Faults: the scan or its listening ports off by default, or on in
// low-power mode; Go's older variables not read (`..._PORTSCAN_DISABLED`
// turns the scan off only for true, 1 or on; `..._INCLUDE_LISTENING`
// only when it reads as a switch; `..._PORTSCAN_PORTS` when the new list
// is not set); a value saved in agent-config.json from an earlier Hub
// push replacing a choice made in the environment (any of its names set,
// or low-power mode for the two switches), or not read at all; a bad
// list kept in part instead of Go's default ports.
#[test]
fn port_scan_settings_follow_go() {
    const ON: &str = "LABTETHER_SERVICES_DISCOVERY_PORT_SCAN_ENABLED";
    const OFF: &str = "LABTETHER_WEBSVC_PORTSCAN_DISABLED";
    const LISTENING: &str = "LABTETHER_SERVICES_DISCOVERY_PORT_SCAN_INCLUDE_LISTENING";
    const OLD_LISTENING: &str = "LABTETHER_WEBSVC_PORTSCAN_INCLUDE_LISTENING";
    const PORTS: &str = "LABTETHER_SERVICES_DISCOVERY_PORT_SCAN_PORTS";
    const OLD_PORTS: &str = "LABTETHER_WEBSVC_PORTSCAN_PORTS";
    const LOW: (&str, &str) = ("LABTETHER_LOW_POWER_MODE", "true");
    let file = Some(
        r#"{"services_discovery_port_scan_enabled":"false",
            "services_discovery_port_scan_include_listening":"false",
            "services_discovery_port_scan_ports":" 8443, 80 "}"#,
    );
    let file_on = Some(
        r#"{"services_discovery_port_scan_enabled":"true",
            "services_discovery_port_scan_include_listening":"1"}"#,
    );
    assert_eq!(scan(&[], None), (true, true, vec![]));
    assert_eq!(scan(&[], file), (false, false, vec![80, 8443]));
    assert_eq!(scan(&[LOW], None), (false, false, vec![]));
    assert_eq!(scan(&[LOW], file_on), (false, false, vec![]));
    assert_eq!(
        scan(&[LOW, (ON, "1"), (LISTENING, "t")], None),
        (true, true, vec![])
    );
    assert_eq!(scan(&[(ON, "false")], file_on), (false, true, vec![]));
    assert_eq!(scan(&[(ON, "maybe")], file), (true, false, vec![80, 8443]));
    for (raw, enabled) in [
        ("TRUE", false),
        ("on", false),
        ("1", false),
        ("yes", true),
        ("t", true),
    ] {
        assert_eq!(scan(&[(ON, "false"), (OFF, raw)], None).0, enabled, "{raw}");
        assert_eq!(scan(&[(OFF, raw)], file_on).0, enabled, "{raw}");
    }
    assert!(scan(&[(LISTENING, "false"), (OLD_LISTENING, "TRUE")], None).1);
    assert!(!scan(&[(LISTENING, "false"), (OLD_LISTENING, "maybe")], None).1);
    assert!(scan(&[(OLD_LISTENING, "maybe")], file).1);
    assert_eq!(scan(&[(PORTS, "9000;8080 9000")], file).2, vec![8080, 9000]);
    assert_eq!(scan(&[(PORTS, "80,abc")], file).2, Vec::<u16>::new());
    assert_eq!(scan(&[(OLD_PORTS, "+3000")], file).2, vec![3000]);
    assert_eq!(
        scan(&[(PORTS, "81"), (OLD_PORTS, "3000")], None).2,
        vec![81]
    );
    assert_eq!(scan(&[(PORTS, "  ")], file).2, vec![80, 8443]);
    let bad = Some(r#"{"services_discovery_port_scan_ports":"80,abc"}"#);
    assert_eq!(scan(&[], bad).2, Vec::<u16>::new());
}

fn proxy(env: &[(&str, &str)], file: Option<&str>) -> (bool, bool, bool, bool) {
    let p = settings(env, file).proxy;
    (p.enabled, p.traefik, p.caddy, p.npm)
}

// Faults: the proxy source or a provider off by default; Go's older
// `LABTETHER_PROXY_DISABLED` not read, or read for any value (off only
// for true, 1 or on); a value saved in agent-config.json from an earlier
// Hub push replacing a choice made in the environment (either name for
// the source), or not read at all; NPM found over http for Go's other
// true words (`t`) or over https for `yes`; an address keeping its
// trailing `/`, NPM's not trimmed, or a password trimmed; the outbound
// private switch taken as unset when it does not read as one (Go then
// refuses private addresses).
#[test]
fn proxy_settings_follow_go() {
    const ON: &str = "LABTETHER_SERVICES_DISCOVERY_PROXY_ENABLED";
    const OFF: &str = "LABTETHER_PROXY_DISABLED";
    const NPM: &str = "LABTETHER_SERVICES_DISCOVERY_PROXY_NPM_ENABLED";
    let file = Some(
        r#"{"services_discovery_proxy_enabled":"false",
            "services_discovery_proxy_traefik_enabled":"0",
            "services_discovery_proxy_caddy_enabled":"F",
            "services_discovery_proxy_npm_enabled":"no"}"#,
    );
    assert_eq!(proxy(&[], None), (true, true, true, true));
    assert_eq!(proxy(&[], file), (false, false, false, true));
    assert!(proxy(&[(ON, "true")], file).0);
    assert!(proxy(&[(OFF, "nope")], file).0);
    assert!(proxy(&[(ON, "maybe")], file).0);
    assert_eq!(proxy(&[(NPM, "false")], None), (true, true, true, false));
    for (raw, enabled) in [("TRUE", false), ("on", false), ("1", false), ("yes", true)] {
        assert_eq!(proxy(&[(ON, "true"), (OFF, raw)], None).0, enabled, "{raw}");
    }
    let p = settings(
        &[
            ("LABTETHER_TRAEFIK_URL", "http://localhost:8080//"),
            ("LABTETHER_NPM_URL", " http://npm.lan:81/ "),
            ("LABTETHER_NPM_PASSWORD", " made up "),
            ("LABTETHER_ALLOW_INSECURE_TRANSPORT", " Yes "),
            ("LABTETHER_OUTBOUND_ALLOW_PRIVATE", "maybe"),
        ],
        None,
    )
    .proxy;
    assert_eq!(p.traefik_url, "http://localhost:8080");
    assert_eq!(p.npm_url, "http://npm.lan:81");
    assert_eq!(p.npm_password.unwrap().expose(), " made up ");
    assert!(p.npm_http);
    assert!(!p.outbound.allow_insecure);
    assert_eq!(p.outbound.allow_private, Some(false));
    let t = settings(&[("LABTETHER_ALLOW_INSECURE_TRANSPORT", "t")], None).proxy;
    assert!(!t.npm_http && t.outbound.allow_insecure);
    assert_eq!(t.outbound.schemes, ["https", "wss", "http", "ws"]);
    assert_eq!(t.outbound.allow_private, None);
}

// Faults: LAN scan turned on by default or affected by low-power mode;
// agent-config.json values not read or overriding a pinned environment
// variable; invalid or public CIDR entries kept in part instead of voiding
// the list; CIDR masking, deduplication or string sort differing from Go;
// leading-zero prefix bits or IPv6 zones accepted; max_hosts outside
// 1..=1024 not falling back to 64.
#[test]
fn lan_scan_settings_follow_go() {
    use crate::web_lan_scan::normalize_cidr_list;
    const ON: &str = "LABTETHER_SERVICES_DISCOVERY_LAN_SCAN_ENABLED";
    const CIDRS: &str = "LABTETHER_SERVICES_DISCOVERY_LAN_SCAN_CIDRS";
    const PORTS: &str = "LABTETHER_SERVICES_DISCOVERY_LAN_SCAN_PORTS";
    const MAX: &str = "LABTETHER_SERVICES_DISCOVERY_LAN_SCAN_MAX_HOSTS";

    let defaults = settings(&[], None).lan_scan;
    assert!(!defaults.enabled);
    assert!(defaults.cidrs.is_empty());
    assert!(defaults.ports.is_empty());
    assert_eq!(defaults.max_hosts, 64);

    // Low-power mode does not pin or alter LAN scan settings.
    let file = Some(
        r#"{"services_discovery_lan_scan_enabled":"true",
            "services_discovery_lan_scan_cidrs":"172.16.5.9/24, 10.0.0.5/24",
            "services_discovery_lan_scan_ports":"8443;80 8443",
            "services_discovery_lan_scan_max_hosts":"128"}"#,
    );
    let from_file = settings(&[("LABTETHER_LOW_POWER_MODE", "true")], file).lan_scan;
    assert!(from_file.enabled);
    assert_eq!(from_file.cidrs, vec!["10.0.0.0/24", "172.16.5.0/24"]);
    assert_eq!(from_file.ports, vec![80, 8443]);
    assert_eq!(from_file.max_hosts, 128);

    // Environment pins win over agent-config.json even when invalid.
    let pinned = settings(
        &[
            (ON, "false"),
            (CIDRS, "127.0.0.1/32,8.8.8.0/24"),
            (PORTS, "80,bad"),
            (MAX, "2000"),
        ],
        file,
    )
    .lan_scan;
    assert!(!pinned.enabled);
    assert!(pinned.cidrs.is_empty());
    assert!(pinned.ports.is_empty());
    assert_eq!(pinned.max_hosts, 64);

    // Blank env variables do not pin over the file.
    let blank_env = settings(&[(ON, " "), (CIDRS, " "), (PORTS, " "), (MAX, " ")], file).lan_scan;
    assert_eq!(blank_env, from_file);

    // Unparsable env bool resets to false even when the file says true.
    assert!(!settings(&[(ON, "maybe")], file).lan_scan.enabled);
    assert_eq!(settings(&[(MAX, "0")], file).lan_scan.max_hosts, 64);
    assert_eq!(settings(&[(MAX, "-5")], file).lan_scan.max_hosts, 64);
    assert_eq!(settings(&[(MAX, "+1024")], file).lan_scan.max_hosts, 1024);

    // Direct CIDR normalization edge cases against Go's netip.ParsePrefix.
    assert_eq!(normalize_cidr_list("  "), Some(vec![]));
    assert_eq!(
        normalize_cidr_list(
            "169.254.1.9/24, 127.0.0.5/28; 172.31.255.9/24\n10.0.0.5/24\tfe80::1/64,fc00::1/64,::1/128,::ffff:127.0.0.1/128"
        ),
        Some(vec![
            "10.0.0.0/24".to_owned(),
            "127.0.0.0/28".to_owned(),
            "169.254.1.0/24".to_owned(),
            "172.31.255.0/24".to_owned(),
            "::1/128".to_owned(),
            "::ffff:127.0.0.1/128".to_owned(),
            "fc00::/64".to_owned(),
            "fe80::/64".to_owned(),
        ])
    );
    for rejected in [
        "8.8.8.0/24",
        "172.15.0.0/16",
        "172.32.0.0/16",
        "100.64.0.0/10",
        "2001:db8::/32",
        "10.0.0.0/08",
        "10.0.0.0/+24",
        "010.0.0.0/24",
        "fe80::1%eth0/64",
        "127.0.0.1/32,8.8.8.8/32",
    ] {
        assert_eq!(normalize_cidr_list(rejected), None, "{rejected}");
    }
}
