//! Input validation helpers for fleet API requests.

use std::collections::BTreeSet;

use super::models::{MAX_EVENT_LEN, MAX_EVENTS, MAX_URL_LEN};

pub(crate) fn require_trimmed(value: &str, field: &str, max_len: usize) -> Result<String, String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err(format!("{field} is required"));
    }
    if trimmed.len() > max_len {
        return Err(format!("{field} exceeds {max_len} characters"));
    }
    Ok(trimmed.to_owned())
}

pub(crate) fn optional_trimmed(value: &str, field: &str, max_len: usize) -> Result<String, String> {
    let trimmed = value.trim();
    if trimmed.len() > max_len {
        return Err(format!("{field} exceeds {max_len} characters"));
    }
    Ok(trimmed.to_owned())
}

pub(crate) fn validate_token(
    value: &str,
    field: &str,
    max_len: usize,
    allow_dot: bool,
) -> Result<String, String> {
    let trimmed = require_trimmed(value, field, max_len)?;
    let valid = trimmed
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-' || (allow_dot && b == b'.'));
    if !valid {
        let extra = if allow_dot { ", dots" } else { "" };
        return Err(format!(
            "{field} may contain only ASCII letters, digits, underscores, hyphens{extra}"
        ));
    }
    Ok(trimmed)
}

pub(crate) fn normalize_unique_list(
    items: &[String],
    field: &str,
    max_count: usize,
    max_item_len: usize,
    sort_output: bool,
) -> Result<Vec<String>, String> {
    if items.len() > max_count {
        return Err(format!("{field} exceeds {max_count} entries"));
    }
    let mut seen = BTreeSet::new();
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let trimmed = require_trimmed(item, field, max_item_len)?;
        if seen.insert(trimmed.clone()) {
            out.push(trimmed);
        }
    }
    if sort_output {
        out.sort();
    }
    Ok(out)
}

pub(crate) fn normalize_events(events: &[String]) -> Result<Vec<String>, String> {
    if events.len() > MAX_EVENTS {
        return Err(format!("events exceeds {MAX_EVENTS} entries"));
    }
    let mut seen = BTreeSet::new();
    for event in events {
        seen.insert(event_filter(event)?);
    }
    Ok(seen.into_iter().collect())
}

/// Reads the name of an event, `*` for every event, or `alert.*` for all that start with
/// `alert.`.
fn event_filter(raw: &str) -> Result<String, String> {
    let filter = require_trimmed(raw, "event", MAX_EVENT_LEN)?;
    let name = filter.strip_suffix(".*").unwrap_or(&filter);
    if filter == "*" || validate_token(name, "event", MAX_EVENT_LEN, true).is_ok() {
        return Ok(filter);
    }
    Err(format!(
        "{filter} is not an event. Use a name like alert.opened, alert.* for all alert events, or * for every event."
    ))
}

pub(crate) fn validate_service_state(raw: &str) -> Result<String, String> {
    let normalized = raw.trim().to_ascii_lowercase();
    let state = if normalized.is_empty() {
        "running"
    } else {
        normalized.as_str()
    };
    match state {
        "running" | "stopped" | "degraded" | "failed" | "restarting" | "unknown" => {
            Ok(state.to_owned())
        }
        _ => Err(
            "service state must be one of running, stopped, degraded, failed, restarting, unknown"
                .to_owned(),
        ),
    }
}

pub(crate) fn validate_http_url(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Enter an address that starts with http:// or https://.".to_owned());
    }
    if trimmed.len() > MAX_URL_LEN {
        return Err(format!("Use at most {MAX_URL_LEN} characters."));
    }
    if trimmed
        .bytes()
        .any(|b| b.is_ascii_control() || b.is_ascii_whitespace())
    {
        return Err("The address cannot contain spaces.".to_owned());
    }
    if trimmed.contains('#') {
        return Err("The address cannot contain #.".to_owned());
    }

    let rest = if let Some(after) = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("HTTPS://"))
        .or_else(|| trimmed.strip_prefix("http://"))
        .or_else(|| trimmed.strip_prefix("HTTP://"))
    {
        after
    } else if let Some((scheme, after)) = trimmed.split_once("://") {
        if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
            return Err("Enter an address that starts with http:// or https://.".to_owned());
        }
        after
    } else {
        return Err("Enter an address that starts with http:// or https://.".to_owned());
    };

    let authority_end = rest.find(['/', '?']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    if authority.is_empty() {
        return Err("Enter an address that starts with http:// or https://.".to_owned());
    }
    if authority.contains('@') {
        return Err("The address cannot contain a user name or password.".to_owned());
    }

    if let Some(after_open) = authority.strip_prefix('[') {
        let Some((ipv6, tail)) = after_open.split_once(']') else {
            return Err("This host name is not valid.".to_owned());
        };
        if ipv6.is_empty()
            || !ipv6
                .bytes()
                .all(|b| b.is_ascii_hexdigit() || b == b':' || b == b'.')
        {
            return Err("This host name is not valid.".to_owned());
        }
        if !tail.is_empty() {
            let Some(port_str) = tail.strip_prefix(':') else {
                return Err("This host name is not valid.".to_owned());
            };
            validate_port(port_str)?;
        }
    } else if let Some((host, port_str)) = authority.rsplit_once(':') {
        validate_hostname(host)?;
        validate_port(port_str)?;
    } else {
        validate_hostname(authority)?;
    }

    Ok(trimmed.to_owned())
}

fn validate_hostname(host: &str) -> Result<(), String> {
    if host.is_empty() || host.starts_with('.') || host.ends_with('.') || host.contains("..") {
        return Err("Enter an address that starts with http:// or https://.".to_owned());
    }
    if !host
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.')
    {
        return Err("This host name is not valid.".to_owned());
    }
    Ok(())
}

fn validate_port(port_str: &str) -> Result<(), String> {
    if port_str.is_empty() || !port_str.bytes().all(|b| b.is_ascii_digit()) {
        return Err("The port goes from 1 to 65535.".to_owned());
    }
    let port: u16 = port_str
        .parse()
        .map_err(|_| "The port goes from 1 to 65535.".to_owned())?;
    if port == 0 {
        return Err("The port goes from 1 to 65535.".to_owned());
    }
    Ok(())
}
