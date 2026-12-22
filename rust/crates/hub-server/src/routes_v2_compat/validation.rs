//! Request validation and query-string parsing helpers for `/api/v2` compat routes.

use super::{ApiError, MAX_FIELD_LEN, MAX_ID_LEN, MAX_PORTS, MAX_URL_LEN};

pub(super) fn parse_optional_id(raw: &str) -> Result<Option<String>, ApiError> {
    let trimmed = check_text(raw, "id", MAX_ID_LEN, false)?;
    if trimmed.is_empty() {
        return Ok(None);
    }
    reject_ws_or_ctrl(&trimmed, "id")?;
    Ok(Some(trimmed))
}

pub(super) fn reject_ws_or_ctrl(value: &str, field: &str) -> Result<(), ApiError> {
    if value.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(ApiError::bad_request(format!(
            "{field} must not contain whitespace or control characters"
        )));
    }
    Ok(())
}

pub(super) fn check_text(
    value: &str,
    field: &str,
    max_len: usize,
    required: bool,
) -> Result<String, ApiError> {
    let trimmed = value.trim();
    if required && trimmed.is_empty() {
        return Err(ApiError::bad_request(format!("{field} is required")));
    }
    if trimmed.len() > max_len {
        return Err(ApiError::bad_request(format!(
            "{field} exceeds {max_len} characters"
        )));
    }
    Ok(trimmed.to_owned())
}

pub(super) fn check_opt(
    value: &Option<String>,
    field: &str,
    max_len: usize,
) -> Result<Option<String>, ApiError> {
    let Some(raw) = value.as_deref() else {
        return Ok(None);
    };
    let trimmed = check_text(raw, field, max_len, false)?;
    Ok((!trimmed.is_empty()).then_some(trimmed))
}

pub(super) fn normalize_ports(raw_ports: &[String]) -> Result<Vec<String>, ApiError> {
    if raw_ports.len() > MAX_PORTS {
        return Err(ApiError::bad_request(format!(
            "ports exceeds {MAX_PORTS} entries"
        )));
    }
    raw_ports
        .iter()
        .filter_map(
            |port| match check_text(port, "port", MAX_FIELD_LEN, false) {
                Ok(s) if s.is_empty() => None,
                Ok(s) => Some(Ok(s)),
                Err(err) => Some(Err(err)),
            },
        )
        .collect()
}

pub(super) fn validate_optional_http_url(
    value: &Option<String>,
) -> Result<Option<String>, ApiError> {
    let Some(url) = check_opt(value, "url", MAX_URL_LEN)? else {
        return Ok(None);
    };
    reject_ws_or_ctrl(&url, "url")?;
    let lower = url.to_ascii_lowercase();
    let valid = (lower.starts_with("http://") && lower.len() > 7)
        || (lower.starts_with("https://") && lower.len() > 8);
    if !valid {
        return Err(ApiError::bad_request("url must use http or https scheme"));
    }
    Ok(Some(url))
}

pub(crate) fn query_param(query: &str, key: &str) -> Result<Option<String>, ApiError> {
    for pair in query.split('&').filter(|p| !p.is_empty()) {
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        if pct_decode(k)? == key {
            let trimmed = pct_decode(v)?;
            let trimmed = trimmed.trim();
            return Ok((!trimmed.is_empty()).then(|| trimmed.to_owned()));
        }
    }
    Ok(None)
}

fn pct_decode(input: &str) -> Result<String, ApiError> {
    let (bytes, mut out, mut i) = (input.as_bytes(), Vec::with_capacity(input.len()), 0);
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = bytes
                .get(i + 1..i + 3)
                .and_then(|pair| std::str::from_utf8(pair).ok())
                .ok_or_else(|| ApiError::bad_request("invalid percent-encoding in query"))?;
            let val = u8::from_str_radix(hex, 16)
                .map_err(|_| ApiError::bad_request("invalid percent-encoding in query"))?;
            out.push(val);
            i += 3;
        } else {
            out.push(if bytes[i] == b'+' { b' ' } else { bytes[i] });
            i += 1;
        }
    }
    String::from_utf8(out).map_err(|_| ApiError::bad_request("query parameter must be valid utf-8"))
}
