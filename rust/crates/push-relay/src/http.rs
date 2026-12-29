//! Shared HTTP response builders and bounded JSON body reader.
//!
//! Responses never echo request content, never include stack traces, and always
//! carry a constant JSON shape with `cache-control: no-store` and `nosniff`.

use std::collections::BTreeMap;

use serde_json::{Value, json};

use crate::runtime::{BodyRead, BodyReader, IncomingRequest, RelayResponse};

/// Largest public API request body the relay will read, checked before JSON parsing.
pub const MAX_BODY_BYTES: usize = 8 * 1024;
const MAX_SAFE_INTEGER: u64 = (1u64 << 53) - 1;

fn base_headers() -> BTreeMap<String, String> {
    BTreeMap::from([
        ("cache-control".to_owned(), "no-store".to_owned()),
        ("x-content-type-options".to_owned(), "nosniff".to_owned()),
    ])
}

/// Builds a JSON response with security headers and optional extra headers.
pub fn json_response(status: u16, body: &Value, extra_headers: &[(&str, &str)]) -> RelayResponse {
    let mut headers = base_headers();
    headers.insert(
        "content-type".to_owned(),
        "application/json; charset=utf-8".to_owned(),
    );
    for (name, value) in extra_headers {
        headers.insert(name.to_ascii_lowercase(), (*value).to_owned());
    }
    RelayResponse {
        status,
        headers,
        body: Some(body.to_string()),
    }
}

/// Builds a `204 No Content` response with security headers.
pub fn no_content() -> RelayResponse {
    RelayResponse {
        status: 204,
        headers: base_headers(),
        body: None,
    }
}

/// Builds a constant-shape `{"error": "<code>"}` JSON error response.
pub fn error_response(status: u16, code: &str, extra_headers: &[(&str, &str)]) -> RelayResponse {
    json_response(status, &json!({ "error": code }), extra_headers)
}

/// Builds a `405 Method Not Allowed` response with an `allow` header.
pub fn method_not_allowed(allowed: &[&str]) -> RelayResponse {
    let allow = allowed.join(", ");
    error_response(405, "method_not_allowed", &[("allow", &allow)])
}

/// Accepts `application/json` with no charset or a UTF-8 charset only.
pub fn is_json_content_type(header: Option<&str>) -> bool {
    let Some(header) = header else {
        return false;
    };
    let mut parts = header
        .split(';')
        .map(|part| part.trim().to_ascii_lowercase());
    let Some(media_type) = parts.next() else {
        return false;
    };
    if media_type != "application/json" {
        return false;
    }
    parts.all(|param| {
        let mut kv = param.splitn(2, '=').map(str::trim);
        let name = kv.next().unwrap_or("");
        let value = kv.next().unwrap_or("");
        name != "charset" || value == "utf-8" || value == "\"utf-8\""
    })
}

/// Reads and parses a JSON request body with a hard byte cap.
///
/// Content type, declared `content-length`, and streamed byte count are all checked
/// before JSON parsing runs. Returns both the raw UTF-8 bytes and parsed JSON value.
pub async fn read_json_body(
    request: &IncomingRequest,
    body: &dyn BodyReader,
    max_bytes: usize,
) -> Result<(Vec<u8>, Value), RelayResponse> {
    if !is_json_content_type(request.header("content-type")) {
        return Err(error_response(415, "unsupported_media_type", &[]));
    }
    if let Some(declared) = request.header("content-length") {
        let trimmed = declared.trim();
        let valid_digits = !trimmed.is_empty() && trimmed.bytes().all(|b| b.is_ascii_digit());
        let parsed = trimmed.parse::<u64>().ok();
        match (valid_digits, parsed) {
            (true, Some(length)) if length <= MAX_SAFE_INTEGER => {
                if length > max_bytes as u64 {
                    return Err(error_response(413, "body_too_large", &[]));
                }
            }
            _ => return Err(error_response(400, "invalid_request", &[])),
        }
    }
    let bytes = match body.read_bounded(max_bytes).await {
        Ok(BodyRead::Bytes(bytes)) => bytes,
        Ok(BodyRead::TooLarge) => return Err(error_response(413, "body_too_large", &[])),
        Err(_) => return Err(error_response(500, "internal", &[])),
    };
    let text = std::str::from_utf8(&bytes).map_err(|_| error_response(400, "invalid_json", &[]))?;
    let value: Value =
        serde_json::from_str(text).map_err(|_| error_response(400, "invalid_json", &[]))?;
    Ok((bytes, value))
}
