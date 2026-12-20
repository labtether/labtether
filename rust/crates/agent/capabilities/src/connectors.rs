//! Local loopback connector probes on Linux, ported from Go's
//! `internal/agentcore/connector_discovery.go`.
//!
//! Probes `127.0.0.1` on the standard local ports for Proxmox VE, Proxmox
//! Backup Server, TrueNAS and Home Assistant (500 ms each) and caches the
//! reachable list for 60 s so heartbeat ticks stay fast.

use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use labtether_agent_config::Settings;
use labtether_agent_core::Features;
use labtether_protocol::ConnectorInfo;

/// Go's local API port probe list (`connector_discovery.go`).
pub(crate) const PROBES: &[(&str, u16)] = &[
    ("proxmox", 8006),
    ("pbs", 8007),
    ("truenas", 443),
    ("homeassistant", 8123),
];

const PROBE_TIMEOUT: Duration = Duration::from_millis(500);
const CACHE_TTL: Duration = Duration::from_secs(60);

pub(crate) struct LocalConnectorCache {
    probes: Vec<(&'static str, u16)>,
    timeout: Duration,
    ttl: Duration,
    cached: Mutex<Option<(Instant, Vec<ConnectorInfo>)>>,
}

impl LocalConnectorCache {
    pub fn new(probes: Vec<(&'static str, u16)>, timeout: Duration, ttl: Duration) -> Self {
        Self {
            probes,
            timeout,
            ttl,
            cached: Mutex::new(None),
        }
    }

    pub fn list(&self) -> Vec<ConnectorInfo> {
        let mut guard = self
            .cached
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some((at, results)) = guard.as_ref()
            && at.elapsed() < self.ttl
        {
            return results.clone();
        }
        let mut results = Vec::new();
        for &(kind, port) in &self.probes {
            let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port);
            if TcpStream::connect_timeout(&addr, self.timeout).is_ok() {
                results.push(ConnectorInfo {
                    r#type: kind.to_owned(),
                    endpoint: format!("https://127.0.0.1:{port}"),
                    reachable: true,
                });
            }
        }
        *guard = Some((Instant::now(), results.clone()));
        results
    }
}

pub fn register(features: &mut Features, _settings: &Settings) {
    let cache = Arc::new(LocalConnectorCache::new(
        PROBES.to_vec(),
        PROBE_TIMEOUT,
        CACHE_TTL,
    ));
    features.heartbeat_connectors(move || cache.list());
}
