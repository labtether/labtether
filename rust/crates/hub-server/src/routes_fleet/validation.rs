//! Input validation helpers for fleet API requests.

use std::collections::BTreeSet;

use super::models::{MAX_CRON_LEN, MAX_EVENT_LEN, MAX_EVENTS, MAX_URL_LEN};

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
        return Err("webhook url is required".to_owned());
    }
    if trimmed.len() > MAX_URL_LEN {
        return Err(format!("webhook url exceeds {MAX_URL_LEN} characters"));
    }
    if trimmed
        .bytes()
        .any(|b| b.is_ascii_control() || b.is_ascii_whitespace())
    {
        return Err("webhook url must not contain whitespace or control characters".to_owned());
    }
    if trimmed.contains('#') {
        return Err("webhook url fragments are not allowed".to_owned());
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
            return Err("webhook url must use http or https scheme".to_owned());
        }
        after
    } else {
        return Err("webhook url must use http or https scheme".to_owned());
    };

    let authority_end = rest.find(['/', '?']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    if authority.is_empty() {
        return Err("webhook url host is required".to_owned());
    }
    if authority.contains('@') {
        return Err("webhook url userinfo is not allowed".to_owned());
    }

    if let Some(after_open) = authority.strip_prefix('[') {
        let Some((ipv6, tail)) = after_open.split_once(']') else {
            return Err("webhook url has an unclosed IPv6 host".to_owned());
        };
        if ipv6.is_empty()
            || !ipv6
                .bytes()
                .all(|b| b.is_ascii_hexdigit() || b == b':' || b == b'.')
        {
            return Err("webhook url has an invalid IPv6 host".to_owned());
        }
        if !tail.is_empty() {
            let Some(port_str) = tail.strip_prefix(':') else {
                return Err("webhook url host is invalid".to_owned());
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
        return Err("webhook url host is required".to_owned());
    }
    if !host
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.')
    {
        return Err("webhook url host contains invalid characters".to_owned());
    }
    Ok(())
}

fn validate_port(port_str: &str) -> Result<(), String> {
    if port_str.is_empty() || !port_str.bytes().all(|b| b.is_ascii_digit()) {
        return Err("webhook url port is invalid".to_owned());
    }
    let port: u16 = port_str
        .parse()
        .map_err(|_| "webhook url port is out of range".to_owned())?;
    if port == 0 {
        return Err("webhook url port must be between 1 and 65535".to_owned());
    }
    Ok(())
}

pub(crate) fn validate_cron_expr(raw: &str) -> Result<String, String> {
    let trimmed = require_trimmed(raw, "cron_expr", MAX_CRON_LEN)?;
    let fields: Vec<&str> = trimmed.split_ascii_whitespace().collect();
    if fields.len() != 5 {
        return Err("cron_expr must have 5 fields (minute hour day month weekday)".to_owned());
    }
    let bounds = [(0_u32, 59_u32), (0, 23), (1, 31), (1, 12), (0, 7)];
    for (field, (min, max)) in fields.iter().zip(bounds) {
        validate_cron_field(field, min, max)?;
    }
    Ok(fields.join(" "))
}

fn validate_cron_field(field: &str, min: u32, max: u32) -> Result<(), String> {
    if field.is_empty() {
        return Err("cron_expr contains an empty field".to_owned());
    }
    for segment in field.split(',') {
        if segment.is_empty() {
            return Err(format!("invalid cron field '{field}'"));
        }
        let (range_part, step_part) = match segment.split_once('/') {
            Some((left, right)) => (left, Some(right)),
            None => (segment, None),
        };
        if let Some(step) = step_part
            && (step.contains('/') || parse_cron_num(step).is_none_or(|n| n == 0))
        {
            return Err(format!("invalid cron step in '{field}'"));
        }
        if range_part == "*" {
            continue;
        }
        if let Some((start_s, end_s)) = range_part.split_once('-') {
            if end_s.contains('-') {
                return Err(format!("invalid cron range in '{field}'"));
            }
            let start = parse_cron_in_bounds(start_s, min, max, field)?;
            let end = parse_cron_in_bounds(end_s, min, max, field)?;
            if start > end {
                return Err(format!("cron range start exceeds end in '{field}'"));
            }
        } else {
            let _ = parse_cron_in_bounds(range_part, min, max, field)?;
        }
    }
    Ok(())
}

fn parse_cron_num(value: &str) -> Option<u32> {
    if value.is_empty() || !value.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    value.parse::<u32>().ok()
}

fn parse_cron_in_bounds(value: &str, min: u32, max: u32, field: &str) -> Result<u32, String> {
    let parsed = parse_cron_num(value).ok_or_else(|| format!("invalid cron field '{field}'"))?;
    if parsed < min || parsed > max {
        return Err(format!("cron value {parsed} out of range {min}..={max}"));
    }
    Ok(parsed)
}
