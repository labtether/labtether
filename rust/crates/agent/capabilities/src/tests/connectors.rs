//! Local loopback connector probe tests against Go's `connector_discovery.go`.

use std::net::TcpListener;
use std::time::Duration;

use crate::connectors::LocalConnectorCache;

// Faults: open local connector port missed, closed port reported reachable,
// endpoint not formatted as `https://127.0.0.1:<port>`, or cache failing to
// reuse results within the TTL.
#[test]
fn local_connectors_probe_and_cache_like_go() {
    let open = TcpListener::bind("127.0.0.1:0").unwrap();
    let open_port = open.local_addr().unwrap().port();
    let closed_listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let closed_port = closed_listener.local_addr().unwrap().port();
    drop(closed_listener);

    let cache = LocalConnectorCache::new(
        vec![("proxmox", open_port), ("pbs", closed_port)],
        Duration::from_millis(200),
        Duration::from_secs(60),
    );
    let first = cache.list();
    assert_eq!(first.len(), 1);
    assert_eq!(first[0].r#type, "proxmox");
    assert_eq!(first[0].endpoint, format!("https://127.0.0.1:{open_port}"));
    assert!(first[0].reachable);

    // Drop the listener: within TTL the cached entry is still returned.
    drop(open);
    let cached = cache.list();
    assert_eq!(cached, first);
}
