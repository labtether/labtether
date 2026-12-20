//! Tailscale parser tests against Go's
//! `internal/agentplatform/tailscale/tailscale_test.go`.

use super::super::tailscale::{parse_status_metadata, parse_version};

// Faults: Tailscale status JSON fields missed, tailnet fallback to
// MagicDNSSuffix keeping its trailing dot, ExitNodeStatus object ignored,
// invalid JSON emitting partial keys, or version token mis-extracted from
// JSON or verbose text.
#[test]
fn tailscale_status_and_version_match_go() {
    let status_json = br#"{
        "BackendState":"Running",
        "CurrentTailnet":{"Name":"labnet","MagicDNSSuffix":"labnet.ts.net."},
        "Self":{"DNSName":"node01.labnet.ts.net","TailscaleIPs":["100.64.0.9","fd7a:115c:a1e0::9"],"ExitNode":false}
    }"#;
    let meta = parse_status_metadata(status_json);
    assert_eq!(
        meta.get("tailscale_backend_state").map(String::as_str),
        Some("Running")
    );
    assert_eq!(
        meta.get("tailscale_tailnet").map(String::as_str),
        Some("labnet")
    );
    assert_eq!(
        meta.get("tailscale_self_dns_name").map(String::as_str),
        Some("node01.labnet.ts.net")
    );
    assert_eq!(
        meta.get("tailscale_self_tailscale_ip").map(String::as_str),
        Some("100.64.0.9,fd7a:115c:a1e0::9")
    );
    assert_eq!(
        meta.get("tailscale_exit_node").map(String::as_str),
        Some("false")
    );

    let fallback_json = br#"{
        "BackendState":"Running",
        "CurrentTailnet":{"MagicDNSSuffix":"lab.example.ts.net."},
        "ExitNodeStatus":{"ID":"n123"},
        "Self":{"DNSName":"node.lab.example.ts.net","TailscaleIPs":["100.100.10.10"]}
    }"#;
    let fallback = parse_status_metadata(fallback_json);
    assert_eq!(
        fallback.get("tailscale_tailnet").map(String::as_str),
        Some("lab.example.ts.net")
    );
    assert_eq!(
        fallback.get("tailscale_exit_node").map(String::as_str),
        Some("true")
    );

    assert!(parse_status_metadata(b"not json").is_empty());

    assert_eq!(
        parse_version(br#"{"short":"1.66.4"}"#).as_deref(),
        Some("1.66.4")
    );
    assert_eq!(parse_version(b"1.70.0\n").as_deref(), Some("1.70.0"));
    assert_eq!(
        parse_version(b"tailscale v1.72.0-tabcdef go1.22.5").as_deref(),
        Some("1.72.0-tabcdef")
    );
    assert_eq!(
        parse_version(b"version V1.74.1+build.2.").as_deref(),
        Some("1.74.1+build.2")
    );
    assert_eq!(parse_version(b"The operation couldn't be completed."), None);
    assert_eq!(parse_version(b"foo1.2.3 bar1.2.3baz"), None);
}
