//! The LAN CIDR scan: Go's `discoverLANScannedServicesWithConfig`
//! (`scan_discovery.go`), `scanLANCandidatePorts`, `parseCIDRList`,
//! `enumerateLANScanHosts` and `enumerateIPv4PrefixHosts`
//! (`scan_lan_hosts.go`), and `knownServiceEndpointMap` (`scan_endpoints.go`).
//!
//! Off unless enabled. Only loopback, private and link-local prefixes pass
//! validation; IPv4 prefixes are enumerated (skipping network and broadcast
//! for `/30` and wider), sorted as strings, deduplicated and capped. Each
//! `(host, port)` not already covered by an earlier service's URL or
//! metadata URLs is dialled (64 at once, 250 ms, TLS hello on HTTPS ports)
//! and kept when it answers an HTTP or HTTPS GET.

use std::collections::BTreeSet;
use std::net::{IpAddr, Ipv4Addr};

use futures_util::StreamExt;
use labtether_agent_config::LanScanSettings;
use labtether_agent_config::web_lan_scan::{mask_ip, normalize_cidr_list, parse_go_prefix};
use labtether_protocol::DiscoveredWebService;

use super::containers::make_service_id;
use super::gourl;
use super::health::Prober;
use super::registry::{self, OTHER};
use super::scan::{ScanHost, answers_http};
use super::urls::{build_service_url, is_likely_https_port, parse_port};

/// Go's `defaultLANScanCandidates` (`scan_lan_hosts.go`).
const DEFAULT_PORTS: [u16; 16] = [
    80, 443, 3000, 4000, 5000, 5601, 7443, 8000, 8080, 8081, 8090, 8123, 8443, 9000, 9090, 9443,
];
/// Go's `maxLANScanCIDRs`, `maxLANScanPorts`, `maxLANScanHosts`,
/// `maxLANScanConcurrency` and `maxUnknownLANScanned` (`collector.go`).
const MAX_CIDRS: usize = 16;
const MAX_PORTS: usize = 64;
const MAX_HOSTS: usize = 1024;
const DEFAULT_MAX_HOSTS: usize = 64;
const MAX_IN_FLIGHT: usize = 64;
const MAX_UNKNOWN: usize = 16;

/// Go's `parseCIDRList`: re-runs `NormalizeDiscoveryCIDRListValue` so a
/// widened prefix whose masked address is no longer local (e.g. `10.0.0.1/0`
/// masked to `0.0.0.0/0`) is rejected before any dial.
pub(crate) fn parse_cidrs(cidrs: &[String]) -> Vec<String> {
    if cidrs.is_empty() {
        return Vec::new();
    }
    let mut parsed = normalize_cidr_list(&cidrs.join(",")).unwrap_or_default();
    parsed.truncate(MAX_CIDRS);
    parsed
}

/// Go's `scanLANCandidatePorts`.
pub(crate) fn candidate_ports(custom: &[u16]) -> Vec<u16> {
    if custom.is_empty() {
        return DEFAULT_PORTS.to_vec();
    }
    custom.iter().copied().take(MAX_PORTS).collect()
}

/// Go's `enumerateIPv4PrefixHosts`.
fn enumerate_ipv4_prefix_hosts(addr: Ipv4Addr, bits: u8, max_hosts: usize) -> Vec<String> {
    if max_hosts == 0 || bits > 32 {
        return Vec::new();
    }
    let IpAddr::V4(masked) = mask_ip(IpAddr::V4(addr), bits) else {
        return Vec::new();
    };
    let size: u64 = 1u64 << (32 - u32::from(bits));
    let mut start = u64::from(u32::from(masked));
    let mut end = start + size - 1;
    if bits <= 30 && size >= 2 {
        start += 1;
        end -= 1;
    }
    if end < start {
        return Vec::new();
    }
    let count = usize::try_from(end - start + 1)
        .unwrap_or(max_hosts)
        .min(max_hosts);
    let mut hosts = Vec::with_capacity(count);
    for ip in start..=end {
        if hosts.len() >= max_hosts {
            break;
        }
        let Ok(raw) = u32::try_from(ip) else {
            break;
        };
        hosts.push(Ipv4Addr::from(raw).to_string());
    }
    hosts
}

/// Go's `enumerateLANScanHosts`: IPv4 prefixes only, deduplicated across
/// CIDRs with Go's per-prefix budget (`max_hosts - hosts.len()`), and
/// sorted lexicographically as strings (`10.0.0.10` before `10.0.0.2`).
pub(crate) fn enumerate_hosts(cidrs: &[String], max_hosts: usize) -> Vec<String> {
    if max_hosts == 0 || cidrs.is_empty() {
        return Vec::new();
    }
    let mut hosts = Vec::with_capacity(max_hosts);
    let mut seen = BTreeSet::new();
    for raw in cidrs {
        let Some((IpAddr::V4(v4), bits)) = parse_go_prefix(raw.trim()) else {
            continue;
        };
        for host in enumerate_ipv4_prefix_hosts(v4, bits, max_hosts - hosts.len()) {
            if !seen.insert(host.clone()) {
                continue;
            }
            hosts.push(host);
            if hosts.len() >= max_hosts {
                hosts.sort();
                return hosts;
            }
        }
    }
    hosts.sort();
    hosts
}

/// Go's `hostPortFromURL` (`scan_endpoints.go`).
fn host_port_from_url(raw: &str) -> Option<(String, u16)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let parsed = gourl::parse(trimmed)?;
    let host = parsed.hostname().trim().to_ascii_lowercase();
    if host.is_empty() {
        return None;
    }
    let port = parse_port(parsed.port()).or(match parsed.scheme.as_str() {
        "http" => Some(80),
        "https" => Some(443),
        _ => None,
    })?;
    Some((host, port))
}

/// Go's `knownServiceEndpointMap`: endpoints already covered by `url`,
/// `raw_url`, `backend_url` and `alt_urls`.
pub(crate) fn known_endpoints(services: &[DiscoveredWebService]) -> BTreeSet<(String, u16)> {
    let mut known = BTreeSet::new();
    for svc in services {
        if let Some(ep) = host_port_from_url(&svc.url) {
            known.insert(ep);
        }
        for key in ["raw_url", "backend_url"] {
            if let Some(raw) = svc.metadata.get(key)
                && let Some(ep) = host_port_from_url(raw)
            {
                known.insert(ep);
            }
        }
        if let Some(raw_alt) = svc.metadata.get("alt_urls") {
            let trimmed = raw_alt.trim();
            if !trimmed.is_empty() {
                for candidate in trimmed.split(',') {
                    if let Some(ep) = host_port_from_url(candidate) {
                        known.insert(ep);
                    }
                }
            }
        }
    }
    known
}

/// The services found by scanning the configured private/local CIDRs.
pub(crate) async fn services(
    settings: &LanScanSettings,
    asset: &dyn Fn() -> String,
    existing: &[DiscoveredWebService],
    host: &dyn ScanHost,
    prober: &dyn Prober,
) -> Vec<DiscoveredWebService> {
    if !settings.enabled {
        return Vec::new();
    }
    let cidrs = parse_cidrs(&settings.cidrs);
    if cidrs.is_empty() {
        log::info!("webservices: lan scan enabled but no CIDRs configured");
        return Vec::new();
    }
    let ports = candidate_ports(&settings.ports);
    if ports.is_empty() {
        return Vec::new();
    }
    let max_hosts = if settings.max_hosts == 0 {
        DEFAULT_MAX_HOSTS
    } else {
        settings.max_hosts.min(MAX_HOSTS)
    };
    let hosts = enumerate_hosts(&cidrs, max_hosts);
    if hosts.is_empty() {
        return Vec::new();
    }
    let existing_endpoints = known_endpoints(existing);
    let targets: Vec<(String, u16)> = hosts
        .iter()
        .flat_map(|scan_host| {
            ports
                .iter()
                .copied()
                .map(move |port| (scan_host.clone(), port))
        })
        .filter(|(scan_host, port)| {
            !existing_endpoints.contains(&(scan_host.to_ascii_lowercase(), *port))
        })
        .collect();
    let mut open: Vec<(String, u16)> = futures_util::stream::iter(targets)
        .map(|(scan_host, port)| async move {
            let reachable = host
                .dial(&scan_host, port, is_likely_https_port(i64::from(port)))
                .await;
            (reachable && answers_http(prober, &scan_host, port).await).then_some((scan_host, port))
        })
        .buffer_unordered(MAX_IN_FLIGHT)
        .filter_map(std::future::ready)
        .collect()
        .await;
    if open.is_empty() {
        return Vec::new();
    }
    open.sort();
    let asset_id = asset();
    let mut unknown = 0;
    let mut found = Vec::new();
    for (scan_host, port) in open {
        let known = registry::unique_by_port(port);
        if known.is_none() {
            if unknown >= MAX_UNKNOWN {
                continue;
            }
            unknown += 1;
        }
        let mut svc = DiscoveredWebService {
            id: make_service_id(&asset_id, "scan", &format!("{scan_host}:{port}")),
            name: format!("Port {port} on {scan_host}"),
            category: OTHER.to_owned(),
            url: build_service_url(&scan_host, i64::from(port)),
            source: "scan".to_owned(),
            host_asset_id: asset_id.clone(),
            ..DiscoveredWebService::default()
        };
        svc.metadata
            .insert("public_port".to_owned(), port.to_string());
        svc.metadata
            .insert("scan_scope".to_owned(), "lan".to_owned());
        svc.metadata
            .insert("scan_target_host".to_owned(), scan_host);
        if let Some(known) = known {
            svc.service_key = known.key.to_owned();
            svc.name = known.name.to_owned();
            svc.category = known.category.to_owned();
            svc.icon_key = known.icon_key.to_owned();
            if !known.health_path.is_empty() {
                svc.metadata
                    .insert("health_path".to_owned(), known.health_path.to_owned());
            }
        }
        found.push(svc);
    }
    if !found.is_empty() {
        log::info!(
            "webservices: lan scan discovered {} services across {} host(s)",
            found.len(),
            hosts.len()
        );
    }
    found
}
