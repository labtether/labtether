//! Hub WebSocket URL derivation and transport-safety checks for v3 agent mode.

use std::net::{IpAddr, Ipv6Addr};

use labtether_agent_config::Environment;

pub(crate) const V3_AGENT_WS_PATH: &str = "/api/v2/agents/ws";

/// Resolves the v3 agent WebSocket URL from environment variables.
///
/// Prefers `LABTETHER_WS_URL`; otherwise derives `wss://` or `ws://` from
/// `LABTETHER_HUB_URL` or `LABTETHER_API_BASE_URL` and ensures the path ends
/// with `/api/v2/agents/ws`. Rejects non-loopback `ws://` unless
/// `allow_insecure` is true.
pub(crate) fn resolve_ws_url(env: &Environment, allow_insecure: bool) -> Result<String, String> {
    let (scheme, authority, path_and_query) = if let Some(raw_ws) = env.get("LABTETHER_WS_URL") {
        let (scheme, authority, rest) = parse_url_parts(raw_ws, "LABTETHER_WS_URL")?;
        let ws_scheme = match scheme.as_str() {
            "wss" => "wss",
            "ws" => "ws",
            _ => {
                return Err(format!(
                    "unsupported LABTETHER_WS_URL scheme {scheme:?}; expected wss:// or ws://"
                ));
            }
        };
        (ws_scheme, authority, rest)
    } else if let Some(raw_hub) = env
        .get("LABTETHER_HUB_URL")
        .or_else(|| env.get("LABTETHER_API_BASE_URL"))
    {
        derive_ws_parts_from_hub_url(raw_hub)?
    } else {
        return Err(
            "missing Hub URL: set LABTETHER_WS_URL, LABTETHER_HUB_URL, or LABTETHER_API_BASE_URL"
                .to_owned(),
        );
    };

    let host = parse_authority_host(&authority)?;
    if scheme == "ws" && !is_loopback_host(&host) && !allow_insecure {
        return Err(format!(
            "refusing insecure ws:// URL for non-loopback host {host:?}; \
             use wss:// or set LABTETHER_ALLOW_INSECURE_TRANSPORT=true"
        ));
    }

    Ok(format!("{scheme}://{authority}{path_and_query}"))
}

fn derive_ws_parts_from_hub_url(raw: &str) -> Result<(&'static str, String, String), String> {
    let (scheme, authority, rest) = parse_url_parts(raw, "Hub URL")?;
    let ws_scheme = match scheme.as_str() {
        "https" | "wss" => "wss",
        "http" | "ws" => "ws",
        _ => {
            return Err(format!(
                "unsupported Hub URL scheme {scheme:?}; expected https:// or http://"
            ));
        }
    };
    if rest.contains('?') {
        return Err("Hub base URL must not contain a query string".to_owned());
    }
    let trimmed_path = rest.trim_end_matches('/');
    let path = if trimmed_path.ends_with(V3_AGENT_WS_PATH) {
        trimmed_path.to_owned()
    } else {
        format!("{trimmed_path}{V3_AGENT_WS_PATH}")
    };
    Ok((ws_scheme, authority, path))
}

fn parse_url_parts(raw: &str, label: &str) -> Result<(String, String, String), String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(format!("{label} must not be empty"));
    }
    if trimmed.bytes().any(|b| b <= 0x20 || b == 0x7f) {
        return Err(format!(
            "{label} must not contain whitespace or control characters"
        ));
    }
    if trimmed.contains('#') {
        return Err(format!("{label} must not contain a URL fragment"));
    }
    let Some((scheme, after_scheme)) = trimmed.split_once("://") else {
        return Err(format!(
            "{label} must include a scheme (for example https:// or wss://)"
        ));
    };
    let path_start = after_scheme.find(['/', '?']).unwrap_or(after_scheme.len());
    Ok((
        scheme.to_ascii_lowercase(),
        after_scheme[..path_start].to_owned(),
        after_scheme[path_start..].to_owned(),
    ))
}

fn parse_authority_host(authority: &str) -> Result<String, String> {
    if authority.is_empty() {
        return Err("Hub URL is missing a host".to_owned());
    }
    if authority.contains('@') {
        return Err("Hub URL must not contain embedded credentials".to_owned());
    }
    if let Some(rest) = authority.strip_prefix('[') {
        let Some((host, tail)) = rest.split_once(']') else {
            return Err("Hub URL has an unterminated IPv6 host".to_owned());
        };
        if host.parse::<Ipv6Addr>().is_err() {
            return Err(format!("Hub URL has an invalid IPv6 host {host:?}"));
        }
        if !tail.is_empty() {
            let Some(port) = tail.strip_prefix(':') else {
                return Err("Hub URL has invalid trailing authority characters".to_owned());
            };
            validate_port(port)?;
        }
        return Ok(host.to_owned());
    }

    let host = if let Some((h, port)) = authority.split_once(':') {
        if port.contains(':') {
            return Err("IPv6 hosts in Hub URL must be enclosed in brackets".to_owned());
        }
        validate_port(port)?;
        h
    } else {
        authority
    };
    if host.is_empty() || host.contains(['[', ']', '\\']) {
        return Err("Hub URL has an invalid host".to_owned());
    }
    Ok(host.to_owned())
}

fn validate_port(port: &str) -> Result<(), String> {
    if port.is_empty() || !port.bytes().all(|b| b.is_ascii_digit()) {
        return Err(format!("invalid port {port:?} in Hub URL"));
    }
    match port.parse::<u16>() {
        Ok(value) if value > 0 => Ok(()),
        _ => Err(format!("invalid port {port:?} in Hub URL")),
    }
}

fn is_loopback_host(host: &str) -> bool {
    host.eq_ignore_ascii_case("localhost")
        || host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
}
