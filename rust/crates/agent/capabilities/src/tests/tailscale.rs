//! Tailscale heartbeat metadata tests through the real `CommandPolicy`.

use super::fakebin::{FakeBin, serial};
use crate::tailscale::collect;

// Faults: tailscale status/version not run through the command rules, version
// JSON fallback to plain `tailscale version` broken, blocked `tailscale`
// still executed, or missing binary failing instead of returning empty.
#[test]
fn tailscale_metadata_runs_through_policy_and_matches_go() {
    let _guard = serial();

    // Missing binary returns no extra metadata.
    let empty = FakeBin::new();
    assert!(collect(&empty.policy(&[])).is_empty());

    // Status JSON + version plain fallback.
    let fake = FakeBin::new();
    fake.program(
        "tailscale",
        r#"
case "$1 $2" in
  "status --json")
    printf '%s' '{"BackendState":"Running","CurrentTailnet":{"MagicDNSSuffix":"lab.example.ts.net."},"ExitNodeStatus":{"ID":"n1"},"Self":{"DNSName":"host.lab.example.ts.net","TailscaleIPs":["100.64.0.9"]}}'
    ;;
  "version --json")
    exit 1
    ;;
  "version ")
    printf 'tailscale v1.72.0-tabcdef go1.22.5\n'
    ;;
  *)
    exit 1
    ;;
esac
"#,
    );
    let meta = collect(&fake.policy(&[]));
    assert_eq!(
        meta.get("tailscale_backend_state").map(String::as_str),
        Some("Running")
    );
    assert_eq!(
        meta.get("tailscale_tailnet").map(String::as_str),
        Some("lab.example.ts.net")
    );
    assert_eq!(
        meta.get("tailscale_self_dns_name").map(String::as_str),
        Some("host.lab.example.ts.net")
    );
    assert_eq!(
        meta.get("tailscale_self_tailscale_ip").map(String::as_str),
        Some("100.64.0.9")
    );
    assert_eq!(
        meta.get("tailscale_exit_node").map(String::as_str),
        Some("true")
    );
    assert_eq!(
        meta.get("tailscale_version").map(String::as_str),
        Some("1.72.0-tabcdef")
    );
    assert_eq!(
        fake.calls("tailscale").unwrap(),
        vec!["status --json", "version --json", "version"]
    );

    // Blocked tailscale is never started by the command policy.
    let blocked = FakeBin::new();
    blocked.program("tailscale", "exit 0");
    let blocked_policy = blocked.policy(&["tailscale"]);
    assert!(collect(&blocked_policy).is_empty());
    assert!(blocked.calls("tailscale").is_none());
}
