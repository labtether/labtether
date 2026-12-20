//! Validation, normalization, JSON formatting, and UTC RFC3339 timestamps for
//! agent settings. Ported from Go's `sysconfig/settings_value_validation.go`.

use std::collections::BTreeMap;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::agent_settings::{
    KEY_DOCKER_ENDPOINT, KEY_SERVICES_LAN_SCAN_CIDRS, KEY_SERVICES_LAN_SCAN_PORTS,
    KEY_SERVICES_PORT_SCAN_PORTS, KEY_TLS_CA_FILE, KEY_WEBRTC_TURN_PASS, KEY_WEBRTC_TURN_URL,
    KEY_WEBRTC_TURN_USER, KEY_WEBRTC_WAYLAND_PIPEWIRE_NODE_ID, SettingType, definition_by_key,
};
use crate::docker::{normalize_endpoint, trim_unix_scheme};
use crate::env::parse_go_bool;
use crate::web_lan_scan::{is_private_or_local_ip, mask_ip, parse_go_prefix};
use crate::web_services::normalize_port_list;

/// Callback validating an `http(s)://` endpoint against the outbound network
/// policy and returning the canonical URL string.
pub type OutboundValidator<'a> = &'a dyn Fn(&str) -> Result<String, String>;

/// Validates and normalizes `raw` for setting `key` without an outbound URL
/// policy hook (syntax validation only).
pub fn normalize_value(key: &str, raw: &str) -> Result<String, String> {
    normalize_value_with_outbound(key, raw, None)
}

/// Validates and normalizes `raw` for setting `key`. When `key` is
/// `docker_endpoint` and the value is an `http://` or `https://` URL, an
/// optional `outbound_check` validates the URL against the outbound network
/// policy and returns the canonical URL string.
pub fn normalize_value_with_outbound(
    key: &str,
    raw: &str,
    outbound_check: Option<OutboundValidator<'_>>,
) -> Result<String, String> {
    let def = definition_by_key(key).ok_or_else(|| format!("unknown agent setting key: {key}"))?;
    let value = raw.trim();
    match def.kind {
        SettingType::String => normalize_string(def.key, value, outbound_check),
        SettingType::Int => {
            let parsed = value
                .parse::<i64>()
                .map_err(|_| format!("{} must be a number", def.key))?;
            if let Some(min) = def.min_int
                && parsed < min
            {
                return Err(format!("{} must be >= {min}", def.key));
            }
            if let Some(max) = def.max_int
                && parsed > max
            {
                return Err(format!("{} must be <= {max}", def.key));
            }
            Ok(parsed.to_string())
        }
        SettingType::Bool => {
            let parsed =
                parse_go_bool(value).ok_or_else(|| format!("{} must be true or false", def.key))?;
            Ok(parsed.to_string())
        }
        SettingType::Enum => {
            for &allowed in def.allowed_values {
                if value.eq_ignore_ascii_case(allowed) {
                    return Ok(allowed.to_owned());
                }
            }
            Err(format!(
                "{} must be one of: {}",
                def.key,
                def.allowed_values.join(", ")
            ))
        }
    }
}

fn normalize_string(
    key: &str,
    value: &str,
    outbound_check: Option<OutboundValidator<'_>>,
) -> Result<String, String> {
    if key == KEY_DOCKER_ENDPOINT {
        return normalize_docker_endpoint(value, outbound_check);
    }
    if matches!(
        key,
        KEY_WEBRTC_TURN_URL
            | KEY_WEBRTC_TURN_USER
            | KEY_WEBRTC_TURN_PASS
            | KEY_WEBRTC_WAYLAND_PIPEWIRE_NODE_ID
            | KEY_TLS_CA_FILE
    ) {
        return Ok(value.to_owned());
    }
    if matches!(
        key,
        KEY_SERVICES_PORT_SCAN_PORTS | KEY_SERVICES_LAN_SCAN_PORTS
    ) {
        if value.is_empty() {
            return Ok(String::new());
        }
        let ports = normalize_port_list(value)
            .ok_or_else(|| format!("{key} must contain only TCP ports between 1 and 65535"))?;
        return Ok(ports
            .iter()
            .map(u16::to_string)
            .collect::<Vec<_>>()
            .join(","));
    }
    if key == KEY_SERVICES_LAN_SCAN_CIDRS {
        return normalize_cidr_list_strict(key, value);
    }
    if value.is_empty() {
        return Err(format!("{key} cannot be empty"));
    }
    Ok(value.to_owned())
}

fn normalize_cidr_list_strict(key: &str, value: &str) -> Result<String, String> {
    if value.is_empty() {
        return Ok(String::new());
    }
    let mut cidrs = Vec::new();
    for token in value.split([',', ';', ' ', '\n', '\t']) {
        let token = token.trim();
        if token.is_empty() {
            continue;
        }
        let (ip, bits) = parse_go_prefix(token)
            .ok_or_else(|| format!("{key} must contain valid CIDR values"))?;
        if !is_private_or_local_ip(ip) {
            return Err(format!("{key} only allows private/local CIDR ranges"));
        }
        cidrs.push(format!("{}/{bits}", mask_ip(ip, bits)));
    }
    cidrs.sort();
    cidrs.dedup();
    Ok(cidrs.join(","))
}

fn normalize_docker_endpoint(
    value: &str,
    outbound_check: Option<OutboundValidator<'_>>,
) -> Result<String, String> {
    if value.is_empty() {
        return Err(format!("{KEY_DOCKER_ENDPOINT} cannot be empty"));
    }
    if value
        .get(..6)
        .is_some_and(|p| p.eq_ignore_ascii_case("npipe:"))
    {
        return normalize_endpoint(value)
            .ok_or_else(|| format!("{KEY_DOCKER_ENDPOINT}: invalid canonical npipe path"));
    }
    if value.starts_with('/') {
        if matches!(value.as_bytes().get(1), Some(b'/' | b'\\')) {
            return Err(format!(
                "{KEY_DOCKER_ENDPOINT} absolute path must not begin with a network-path prefix"
            ));
        }
        return Ok(value.to_owned());
    }
    if let Some(path) = trim_unix_scheme(value) {
        if path.is_empty() || !path.starts_with('/') {
            return Err(format!("{KEY_DOCKER_ENDPOINT} unix path must be absolute"));
        }
        return Ok(format!("unix://{path}"));
    }
    let Some((scheme, rest)) = value.split_once("://") else {
        return Err(format!(
            "{KEY_DOCKER_ENDPOINT} must be an absolute unix path, unix:// path, canonical npipe path, or http(s) URL"
        ));
    };
    let host_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    if rest[..host_end].is_empty() {
        return Err(format!(
            "{KEY_DOCKER_ENDPOINT} must be an absolute unix path, unix:// path, canonical npipe path, or http(s) URL"
        ));
    }
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        return Err(format!(
            "{KEY_DOCKER_ENDPOINT} URL scheme must be http or https"
        ));
    }
    if let Some(check) = outbound_check {
        let validated = check(value).map_err(|err| {
            format!("{KEY_DOCKER_ENDPOINT} is not allowed by outbound policy: {err}")
        })?;
        let kept = validated.split(['?', '#']).next().unwrap_or(&validated);
        return Ok(kept.trim_end_matches('/').to_owned());
    }
    let kept = value.split(['?', '#']).next().unwrap_or(value);
    Ok(kept.trim_end_matches('/').to_owned())
}

/// Formats a setting map as pretty-printed JSON (`settings show`).
pub fn format_values_json(values: &BTreeMap<String, String>) -> String {
    serde_json::to_string_pretty(values).unwrap_or_else(|_| "{}".to_owned())
}

/// Formats `time` as UTC RFC3339 (`YYYY-MM-DDTHH:MM:SSZ`).
pub fn utc_rfc3339(time: SystemTime) -> String {
    let seconds = time.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    format_utc_seconds(seconds, None)
}

/// Current UTC time formatted as RFC3339 (`YYYY-MM-DDTHH:MM:SSZ`).
pub fn utc_rfc3339_now() -> String {
    utc_rfc3339(SystemTime::now())
}

/// Current UTC time formatted as RFC3339Nano (`YYYY-MM-DDTHH:MM:SS.nnnnnnnnnZ`).
pub fn utc_rfc3339_nano_now() -> String {
    let dur = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    format_utc_seconds(dur.as_secs(), Some(dur.subsec_nanos()))
}

fn format_utc_seconds(seconds: u64, nanos: Option<u32>) -> String {
    let days = (seconds / 86_400) as i64;
    let rest = seconds % 86_400;
    let (year, month, day) = civil_from_days(days);
    let hour = rest / 3600;
    let minute = (rest % 3600) / 60;
    let second = rest % 60;
    match nanos {
        Some(ns) if ns > 0 => {
            let frac = format!("{ns:09}");
            let trimmed = frac.trim_end_matches('0');
            format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{trimmed}Z")
        }
        _ => format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z"),
    }
}

/// Howard Hinnant's days-to-civil algorithm.
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, day)
}
