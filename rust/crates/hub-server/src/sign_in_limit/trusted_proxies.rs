//! Trusted reverse-proxy CIDR matching and client IP extraction.
//!
//! By default the list is empty and every forwarding header is ignored, so clients cannot
//! spoof `X-Forwarded-For` or `X-Real-IP`. When `LABTETHER_TRUSTED_PROXIES` names one or
//! more proxy IPs or CIDRs and the TCP peer matches one of them, `X-Forwarded-For` is
//! walked right-to-left skipping trusted proxies to recover the real client IP.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::Arc;

use axum::http::HeaderMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum IpNet {
    V4 { network: u32, mask: u32 },
    V6 { network: u128, mask: u128 },
}

impl IpNet {
    fn from_ip(ip: IpAddr, prefix: u8) -> Result<Self, String> {
        match ip {
            IpAddr::V4(v4) => {
                if prefix > 32 {
                    return Err(format!("IPv4 prefix /{prefix} exceeds 32"));
                }
                let mask = if prefix == 0 {
                    0
                } else {
                    u32::MAX << (32 - prefix)
                };
                Ok(Self::V4 {
                    network: u32::from(v4) & mask,
                    mask,
                })
            }
            IpAddr::V6(v6) => {
                if prefix > 128 {
                    return Err(format!("IPv6 prefix /{prefix} exceeds 128"));
                }
                if let Some(v4) = v6.to_ipv4_mapped()
                    && prefix >= 96
                {
                    return Self::from_ip(IpAddr::V4(v4), prefix - 96);
                }
                let mask = if prefix == 0 {
                    0
                } else {
                    u128::MAX << (128 - prefix)
                };
                Ok(Self::V6 {
                    network: u128::from(v6) & mask,
                    mask,
                })
            }
        }
    }

    fn parse(raw: &str) -> Result<Self, String> {
        let entry = raw.trim();
        if entry.is_empty() {
            return Err("empty proxy entry".to_owned());
        }
        match entry.split_once('/') {
            Some((addr_part, prefix_part)) => {
                let ip: IpAddr = addr_part
                    .trim()
                    .parse()
                    .map_err(|_| format!("invalid IP address '{addr_part}'"))?;
                let prefix: u8 = prefix_part
                    .trim()
                    .parse()
                    .map_err(|_| format!("invalid CIDR prefix '{prefix_part}'"))?;
                Self::from_ip(ip, prefix)
            }
            None => {
                let ip: IpAddr = entry
                    .parse()
                    .map_err(|_| format!("invalid IP address '{entry}'"))?;
                let ip = ip.to_canonical();
                let prefix = match ip {
                    IpAddr::V4(_) => 32,
                    IpAddr::V6(_) => 128,
                };
                Self::from_ip(ip, prefix)
            }
        }
    }

    fn contains(self, ip: IpAddr) -> bool {
        match (self, ip.to_canonical()) {
            (Self::V4 { network, mask }, IpAddr::V4(v4)) => (u32::from(v4) & mask) == network,
            (Self::V6 { network, mask }, IpAddr::V6(v6)) => (u128::from(v6) & mask) == network,
            _ => false,
        }
    }
}

/// Configured reverse proxies whose forwarding headers are trusted for rate limiting.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TrustedProxies {
    nets: Arc<Vec<IpNet>>,
}

impl TrustedProxies {
    /// Parses a comma-separated list of IP addresses and/or CIDRs (for example
    /// `"127.0.0.1, 10.0.0.0/8, fd00::/8"`). Empty input trusts no proxies.
    pub fn parse(raw: &str) -> Result<Self, String> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Ok(Self::default());
        }
        let mut nets = Vec::new();
        for part in trimmed.split(',') {
            let net = IpNet::parse(part).map_err(|why| {
                format!(
                    "invalid LABTETHER_TRUSTED_PROXIES entry '{}': {why}",
                    part.trim()
                )
            })?;
            nets.push(net);
        }
        Ok(Self {
            nets: Arc::new(nets),
        })
    }

    pub fn is_empty(&self) -> bool {
        self.nets.is_empty()
    }

    pub fn contains(&self, ip: IpAddr) -> bool {
        let ip = ip.to_canonical();
        self.nets.iter().any(|net| net.contains(ip))
    }

    /// Resolves the effective client IP for rate limiting.
    ///
    /// Ignores `X-Forwarded-For` and `X-Real-IP` unless `peer` is in this trusted list.
    /// Walks `X-Forwarded-For` right-to-left skipping trusted proxy hops and falls back to
    /// `X-Real-IP` only when `X-Forwarded-For` is absent.
    pub fn resolve_client(&self, peer: Option<IpAddr>, headers: &HeaderMap) -> Option<IpAddr> {
        let peer = peer?.to_canonical();
        if self.is_empty() || !self.contains(peer) {
            return Some(peer);
        }

        let xff: Vec<&str> = headers
            .get_all("x-forwarded-for")
            .iter()
            .filter_map(|value| value.to_str().ok())
            .flat_map(|value| value.split(','))
            .map(str::trim)
            .filter(|part| !part.is_empty())
            .collect();

        if !xff.is_empty() {
            let mut last_trusted: Option<IpAddr> = None;
            for entry in xff.into_iter().rev() {
                let Ok(ip) = parse_forwarded_ip(entry) else {
                    return last_trusted.or(Some(peer));
                };
                if !self.contains(ip) {
                    return Some(ip);
                }
                last_trusted = Some(ip);
            }
            return last_trusted.or(Some(peer));
        }

        if let Some(real_ip) = headers
            .get("x-real-ip")
            .and_then(|value| value.to_str().ok())
            .and_then(|value| parse_forwarded_ip(value).ok())
        {
            return Some(real_ip);
        }

        Some(peer)
    }
}

fn parse_forwarded_ip(raw: &str) -> Result<IpAddr, ()> {
    let trimmed = raw.trim();
    if let Ok(ip) = trimmed.parse::<IpAddr>() {
        return Ok(ip.to_canonical());
    }
    // Some proxies include an optional port or brackets; keep strict IP-only parsing
    // except canonicalizing explicit bracketed IPv6 literals without port.
    let unbracketed = trimmed.strip_prefix('[').and_then(|s| s.strip_suffix(']'));
    if let Some(inner) = unbracketed
        && let Ok(v6) = inner.parse::<Ipv6Addr>()
    {
        return Ok(IpAddr::V6(v6).to_canonical());
    }
    let _ = Ipv4Addr::UNSPECIFIED;
    Err(())
}

#[cfg(test)]
mod tests {
    use std::net::IpAddr;

    use axum::http::HeaderMap;

    use super::TrustedProxies;

    fn ip(text: &str) -> IpAddr {
        text.parse().expect("valid test ip")
    }

    fn headers_with(pairs: &[(&str, &str)]) -> HeaderMap {
        let mut headers = HeaderMap::new();
        for (name, value) in pairs {
            let name = axum::http::header::HeaderName::from_bytes(name.as_bytes()).unwrap();
            let value = axum::http::HeaderValue::from_str(value).unwrap();
            headers.append(name, value);
        }
        headers
    }

    /// Risk: a client spoofs `X-Forwarded-For` or `X-Real-IP` to bypass rate limiting when no
    /// trusted proxy is configured or when connecting directly.
    #[test]
    fn spoofed_headers_are_ignored_without_trusted_proxy() {
        let empty = TrustedProxies::parse("").unwrap();
        assert!(empty.is_empty());
        let headers = headers_with(&[
            ("x-forwarded-for", "203.0.113.99"),
            ("x-real-ip", "203.0.113.88"),
        ]);
        assert_eq!(
            empty.resolve_client(Some(ip("198.51.100.7")), &headers),
            Some(ip("198.51.100.7"))
        );

        let only_local = TrustedProxies::parse("127.0.0.1, 10.0.0.0/8").unwrap();
        assert_eq!(
            only_local.resolve_client(Some(ip("198.51.100.7")), &headers),
            Some(ip("198.51.100.7"))
        );
    }

    /// Risk: behind one or more trusted proxies, either everyone shares the proxy IP or an
    /// attacker-prepended `X-Forwarded-For` value wins over the rightmost untrusted hop.
    #[test]
    fn trusted_proxies_extract_rightmost_untrusted_client_ip() {
        let proxies = TrustedProxies::parse("127.0.0.1, 10.0.0.0/8, fd00::/8").unwrap();

        // Single proxy with X-Forwarded-For.
        let single = headers_with(&[("x-forwarded-for", "203.0.113.10")]);
        assert_eq!(
            proxies.resolve_client(Some(ip("127.0.0.1")), &single),
            Some(ip("203.0.113.10"))
        );

        // Multiple proxies with a spoofed leftmost IP: right-to-left skips 10.0.0.2 and stops at 203.0.113.42.
        let chain = headers_with(&[
            ("x-forwarded-for", "198.51.100.1, 203.0.113.42"),
            ("x-forwarded-for", "10.0.0.2"),
            ("x-real-ip", "198.51.100.9"),
        ]);
        assert_eq!(
            proxies.resolve_client(Some(ip("::ffff:10.0.0.1")), &chain),
            Some(ip("203.0.113.42"))
        );

        // X-Real-IP is used only when X-Forwarded-For is absent.
        let real_only = headers_with(&[("x-real-ip", "203.0.113.55")]);
        assert_eq!(
            proxies.resolve_client(Some(ip("10.1.2.3")), &real_only),
            Some(ip("203.0.113.55"))
        );

        // IPv6 trusted proxy forwarding an IPv6 client.
        let v6 = headers_with(&[("x-forwarded-for", "2001:db8::42, fd00::1")]);
        assert_eq!(
            proxies.resolve_client(Some(ip("fd00::2")), &v6),
            Some(ip("2001:db8::42"))
        );

        // Malformed rightmost X-Forwarded-For does not fall back to a spoofed leftmost value.
        let bad = headers_with(&[("x-forwarded-for", "203.0.113.7, not-an-ip")]);
        assert_eq!(
            proxies.resolve_client(Some(ip("10.0.0.5")), &bad),
            Some(ip("10.0.0.5"))
        );
    }

    /// Risk: typos in `LABTETHER_TRUSTED_PROXIES` silently misconfigure rate limiting.
    #[test]
    fn invalid_proxy_entries_are_rejected() {
        for bad in ["not-an-ip", "10.0.0.0/33", "fd00::/129", "10.0.0.1, "] {
            assert!(TrustedProxies::parse(bad).is_err(), "{bad}");
        }
    }
}
