//! LAN CIDR web service scan settings, as the Go agent's `LoadConfig`
//! (`config.go`, `settings_env_pins.go`) and
//! `NormalizeDiscoveryCIDRListValue` (`sysconfig/settings_value_validation.go`)
//! read them:
//!
//! - off by default (`LABTETHER_SERVICES_DISCOVERY_LAN_SCAN_ENABLED`);
//! - CIDR list (`LABTETHER_SERVICES_DISCOVERY_LAN_SCAN_CIDRS`), private,
//!   loopback and link-local prefixes only, masked, sorted and deduplicated;
//!   one invalid or non-local entry voids the list;
//! - port list (`LABTETHER_SERVICES_DISCOVERY_LAN_SCAN_PORTS`), empty for
//!   Go's 16 default LAN ports;
//! - host cap (`LABTETHER_SERVICES_DISCOVERY_LAN_SCAN_MAX_HOSTS`), default
//!   64, accepted between 1 and 1024 (anything else gives 64).
//!
//! `agent-config.json`'s `services_discovery_lan_scan_*` keys win over the
//! defaults; a non-blank environment variable pins its key over the file.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use crate::env::Environment;
use crate::web_services::normalize_port_list;

pub const DEFAULT_MAX_HOSTS: usize = 64;
pub const MAX_HOSTS: usize = 1024;

const ENABLED_VARIABLE: &str = "LABTETHER_SERVICES_DISCOVERY_LAN_SCAN_ENABLED";
const CIDRS_VARIABLE: &str = "LABTETHER_SERVICES_DISCOVERY_LAN_SCAN_CIDRS";
const PORTS_VARIABLE: &str = "LABTETHER_SERVICES_DISCOVERY_LAN_SCAN_PORTS";
const MAX_HOSTS_VARIABLE: &str = "LABTETHER_SERVICES_DISCOVERY_LAN_SCAN_MAX_HOSTS";

/// Go's `ServicesDiscoveryLANScan*` settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LanScanSettings {
    pub enabled: bool,
    /// Normalized masked CIDR strings, sorted, each once.
    pub cidrs: Vec<String>,
    /// Normalized ports, sorted, each once; empty for Go's defaults.
    pub ports: Vec<u16>,
    /// Host cap in 1..=1024 (64 by default).
    pub max_hosts: usize,
}

impl Default for LanScanSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            cidrs: Vec::new(),
            ports: Vec::new(),
            max_hosts: DEFAULT_MAX_HOSTS,
        }
    }
}

/// The `services_discovery_lan_scan_*` values found in `agent-config.json`.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct FileLanScan {
    pub enabled: Option<bool>,
    pub cidrs: Option<Vec<String>>,
    pub ports: Option<Vec<u16>>,
    pub max_hosts: Option<usize>,
}

/// Parses one prefix using Go's `netip.ParsePrefix` rules: `<ip>/<bits>`,
/// no zone, no sign or leading zero on multi-digit prefix length.
pub fn parse_go_prefix(raw: &str) -> Option<(IpAddr, u8)> {
    let (ip_str, bits_str) = raw.split_once('/')?;
    if ip_str.contains('%') || bits_str.is_empty() || !bits_str.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    if bits_str.len() > 1 && bits_str.starts_with('0') {
        return None;
    }
    let bits: u8 = bits_str.parse().ok()?;
    if let Ok(v4) = ip_str.parse::<Ipv4Addr>() {
        return (bits <= 32).then_some((IpAddr::V4(v4), bits));
    }
    if let Ok(v6) = ip_str.parse::<Ipv6Addr>() {
        return (bits <= 128).then_some((IpAddr::V6(v6), bits));
    }
    None
}

fn is_private_or_local_v4(v4: Ipv4Addr) -> bool {
    v4.is_loopback() || v4.is_private() || v4.is_link_local()
}

/// Go's `isPrivateOrLocalCIDR` (`settings_value_validation.go`): loopback,
/// RFC 1918 / RFC 4193 private, or link-local unicast (including IPv4-mapped
/// IPv6, which Go's `netip.Addr` predicates classify by their IPv4 part).
pub fn is_private_or_local_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_private_or_local_v4(v4),
        IpAddr::V6(v6) => {
            v6.is_loopback()
                || (v6.segments()[0] & 0xfe00) == 0xfc00
                || (v6.segments()[0] & 0xffc0) == 0xfe80
                || v6.to_ipv4_mapped().is_some_and(is_private_or_local_v4)
        }
    }
}

/// Masks `ip` to `bits` prefix bits, as Go's `netip.Prefix.Masked`.
pub fn mask_ip(ip: IpAddr, bits: u8) -> IpAddr {
    match ip {
        IpAddr::V4(v4) => {
            let mask = if bits == 0 {
                0
            } else {
                !0u32 << (32 - u32::from(bits))
            };
            IpAddr::V4(Ipv4Addr::from(u32::from(v4) & mask))
        }
        IpAddr::V6(v6) => {
            let mask = if bits == 0 {
                0
            } else {
                !0u128 << (128 - u32::from(bits))
            };
            IpAddr::V6(Ipv6Addr::from(u128::from(v6) & mask))
        }
    }
}

/// Go's `NormalizeDiscoveryCIDRListValue`: entries split at commas,
/// semicolons, spaces, tabs and new lines, each parsed as a strict CIDR
/// prefix with a loopback, private or link-local address, masked, sorted
/// as strings and deduplicated. `None` if any entry is invalid or public.
pub fn normalize_cidr_list(raw: &str) -> Option<Vec<String>> {
    let mut cidrs = Vec::new();
    for token in raw.split([',', ';', ' ', '\n', '\t']) {
        let token = token.trim();
        if token.is_empty() {
            continue;
        }
        let (addr, bits) = parse_go_prefix(token)?;
        if !is_private_or_local_ip(addr) {
            return None;
        }
        let masked = mask_ip(addr, bits);
        cidrs.push(format!("{masked}/{bits}"));
    }
    cidrs.sort();
    cidrs.dedup();
    Some(cidrs)
}

/// Go's `strconv.Atoi` filtered to `1..=MAX_HOSTS`.
pub(crate) fn parse_max_hosts(raw: &str) -> Option<usize> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let parsed: i64 = trimmed.parse().ok()?;
    let value = usize::try_from(parsed).ok()?;
    (1..=MAX_HOSTS).contains(&value).then_some(value)
}

pub(crate) fn load(env: &Environment, file: &FileLanScan) -> LanScanSettings {
    let enabled = match (env.get(ENABLED_VARIABLE), file.enabled) {
        (None, Some(enabled)) => enabled,
        _ => env.bool_or(ENABLED_VARIABLE, false),
    };
    let cidrs = match env.get(CIDRS_VARIABLE) {
        Some(raw) => normalize_cidr_list(raw).unwrap_or_default(),
        None => file.cidrs.clone().unwrap_or_default(),
    };
    let ports = match env.get(PORTS_VARIABLE) {
        Some(raw) => normalize_port_list(raw).unwrap_or_default(),
        None => file.ports.clone().unwrap_or_default(),
    };
    let max_hosts = match env.get(MAX_HOSTS_VARIABLE) {
        Some(raw) => parse_max_hosts(raw).unwrap_or(DEFAULT_MAX_HOSTS),
        None => file.max_hosts.unwrap_or(DEFAULT_MAX_HOSTS),
    };
    LanScanSettings {
        enabled,
        cidrs,
        ports,
        max_hosts,
    }
}
