//! Signed internal egress hop (`/_internal/apns`) from the custom domain to the
//! Worker's `workers.dev` origin.
//!
//! The public domain's Authenticated Origin Pulls client-certificate setting breaks
//! direct outbound APNs requests on the custom domain; re-entering this same Worker
//! via its `workers.dev` origin starts a fresh request context without that zone rule.

use std::collections::BTreeMap;

use hmac::{Hmac, KeyInit, Mac};
use serde::Serialize;
use serde_json::Value;
use sha2::Sha256;
use url::Url;

use crate::apns::APNS_TIMEOUT_MS;
use crate::encoding::{hex_decode, hex_encode};
use crate::http::{error_response, read_json_body};
use crate::runtime::{
    BodyReader, Env, IncomingRequest, OutboundRequest, OutboundResponse, RelayResponse,
    RelayRuntime,
};

pub const EGRESS_PATH: &str = "/_internal/apns";
pub const MAX_ENVELOPE_BYTES: usize = 16 * 1024;
const MAX_PAYLOAD_BYTES: usize = 5120;
pub const SIGNATURE_HEADER: &str = "x-labtether-egress-signature";
const SIGNATURE_LIFETIME_MS: i64 = 30_000;
const CLOCK_SKEW_MS: i64 = 5_000;
pub const TRANSPORT_ERROR_HEADER: &str = "x-labtether-egress-error";

const APPLE_ORIGINS: &[&str] = &[
    "https://api.push.apple.com",
    "https://api.sandbox.push.apple.com",
];
const APNS_HEADERS: &[&str] = &[
    "authorization",
    "apns-topic",
    "apns-push-type",
    "apns-priority",
    "apns-expiration",
    "apns-collapse-id",
    "content-type",
];

type HmacSha256 = Hmac<Sha256>;

/// Envelope JSON layout matching the legacy JS Worker field order for zero-downtime
/// rolling deploys.
#[derive(Serialize)]
struct OutboundEnvelope {
    expires: i64,
    url: String,
    method: String,
    headers: BTreeMap<String, String>,
    body: String,
}

struct ValidatedEnvelope {
    url: String,
    headers: BTreeMap<String, String>,
    body: String,
}

/// Returns `scheme://host[:port]` for an `http`/`https` URL.
pub(crate) fn url_origin(url: &Url) -> String {
    url.origin().ascii_serialization()
}

/// Returns whether both `APNS_EGRESS_ORIGIN` and `APNS_EGRESS_SECRET` are valid.
pub fn egress_configured(env: &Env) -> bool {
    let Some(raw_origin) = env.apns_egress_origin.as_deref() else {
        return false;
    };
    let Some(secret) = env.apns_egress_secret.as_deref() else {
        return false;
    };
    let Ok(url) = Url::parse(raw_origin) else {
        return false;
    };
    if url_origin(&url) != raw_origin
        || url.scheme() != "https"
        || url.port().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.path() != "/"
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return false;
    }
    let Some(host) = url.host_str() else {
        return false;
    };
    is_valid_workers_dev_host(host) && is_hex64(secret)
}

fn is_valid_workers_dev_host(host: &str) -> bool {
    let Some(rest) = host.strip_prefix("labtether-push-relay.") else {
        return false;
    };
    let Some(subdomain) = rest.strip_suffix(".workers.dev") else {
        return false;
    };
    !subdomain.is_empty()
        && subdomain
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

fn is_hex64(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|b| b.is_ascii_hexdigit())
}

fn sign_hmac(secret: &str, body: &[u8]) -> Result<String, String> {
    let mut mac =
        HmacSha256::new_from_slice(secret.as_bytes()).map_err(|_| "invalid HMAC key".to_owned())?;
    mac.update(body);
    Ok(hex_encode(&mac.finalize().into_bytes()))
}

fn verify_hmac(secret: &str, signature_hex: &str, body: &[u8]) -> bool {
    let Some(sig_bytes) = hex_decode(signature_hex) else {
        return false;
    };
    let Ok(mut mac) = HmacSha256::new_from_slice(secret.as_bytes()) else {
        return false;
    };
    mac.update(body);
    mac.verify_slice(&sig_bytes).is_ok()
}

/// Wraps an APNs request in a short-lived HMAC-signed envelope and forwards it to
/// `APNS_EGRESS_ORIGIN/_internal/apns`.
pub async fn forward_push(
    outbound: OutboundRequest,
    env: &Env,
    runtime: &dyn RelayRuntime,
    now_ms: i64,
) -> Result<OutboundResponse, String> {
    if !egress_configured(env) {
        return Err("Push transport is not configured".to_owned());
    }
    let origin = env.apns_egress_origin.as_deref().unwrap_or("");
    let secret = env.apns_egress_secret.as_deref().unwrap_or("");
    let headers = outbound
        .headers
        .into_iter()
        .map(|(k, v)| (k.to_ascii_lowercase(), v))
        .collect();
    let envelope = OutboundEnvelope {
        expires: now_ms.saturating_add(SIGNATURE_LIFETIME_MS),
        url: outbound.url,
        method: outbound.method,
        headers,
        body: outbound.body,
    };
    let body = serde_json::to_string(&envelope).map_err(|e| e.to_string())?;
    if body.len() > MAX_ENVELOPE_BYTES {
        return Err("Push transport body is too large".to_owned());
    }
    let signature = sign_hmac(secret, body.as_bytes())?;
    let target = format!("{origin}{EGRESS_PATH}");
    let response = runtime
        .fetch_outbound(OutboundRequest {
            url: target,
            method: "POST".to_owned(),
            headers: BTreeMap::from([
                ("content-type".to_owned(), "application/json".to_owned()),
                (SIGNATURE_HEADER.to_owned(), signature),
            ]),
            body,
            timeout_ms: outbound.timeout_ms,
        })
        .await?;
    if (300..400).contains(&response.status) || response.header(TRANSPORT_ERROR_HEADER).is_some() {
        return Err("Push transport connection failed".to_owned());
    }
    Ok(response)
}

/// Handles `POST /_internal/apns` on the `workers.dev` egress origin.
pub async fn handle_egress(
    request: &IncomingRequest,
    body: &dyn BodyReader,
    env: &Env,
    runtime: &dyn RelayRuntime,
) -> RelayResponse {
    if !egress_configured(env) {
        return error_response(503, "not_configured", &[]);
    }
    let origin = env.apns_egress_origin.as_deref().unwrap_or("");
    let Ok(url) = Url::parse(&request.url) else {
        return error_response(404, "not_found", &[]);
    };
    if url_origin(&url) != origin || request.method != "POST" {
        return error_response(404, "not_found", &[]);
    }
    let signature = request.header(SIGNATURE_HEADER).unwrap_or("");
    if !is_hex64(signature) {
        return error_response(403, "forbidden", &[]);
    }
    let (raw_bytes, parsed) = match read_json_body(request, body, MAX_ENVELOPE_BYTES).await {
        Ok(res) => res,
        Err(resp) => return resp,
    };
    let secret = env.apns_egress_secret.as_deref().unwrap_or("");
    if !verify_hmac(secret, signature, &raw_bytes) {
        return error_response(403, "forbidden", &[]);
    }
    // Check expiry against current time AFTER reading the body so a stalled stream
    // cannot extend a signature past its lifetime.
    let now_ms = runtime.now_ms();
    let Some(envelope) = validate_envelope(&parsed, now_ms) else {
        return error_response(400, "invalid_request", &[]);
    };
    let outbound = OutboundRequest {
        url: envelope.url,
        method: "POST".to_owned(),
        headers: envelope.headers,
        body: envelope.body,
        timeout_ms: APNS_TIMEOUT_MS,
    };
    let Ok(response) = runtime.fetch_outbound(outbound).await else {
        // Native fetch errors can contain the device URL. Never log or return them.
        return error_response(
            502,
            "apns_unreachable",
            &[(TRANSPORT_ERROR_HEADER, "unreachable")],
        );
    };
    if (300..400).contains(&response.status) {
        return error_response(
            502,
            "apns_unreachable",
            &[(TRANSPORT_ERROR_HEADER, "unreachable")],
        );
    }
    RelayResponse {
        status: response.status,
        headers: response.headers,
        body: Some(response.body),
    }
}

fn validate_envelope(value: &Value, now_ms: i64) -> Option<ValidatedEnvelope> {
    let obj = value.as_object()?;
    if obj.len() != 5 {
        return None;
    }
    for key in ["body", "expires", "headers", "method", "url"] {
        if !obj.contains_key(key) {
            return None;
        }
    }
    let expires_num = obj.get("expires")?.as_number()?;
    if expires_num.is_f64() {
        return None;
    }
    let expires = expires_num.as_i64()?;
    if expires < now_ms || expires > now_ms.saturating_add(SIGNATURE_LIFETIME_MS + CLOCK_SKEW_MS) {
        return None;
    }
    if obj.get("method")?.as_str()? != "POST" {
        return None;
    }
    let raw_url = obj.get("url")?.as_str()?;
    let body = obj.get("body")?.as_str()?;
    if body.len() > MAX_PAYLOAD_BYTES {
        return None;
    }
    let target = Url::parse(raw_url).ok()?;
    let target_origin = url_origin(&target);
    if !APPLE_ORIGINS.contains(&target_origin.as_str())
        || target.port().is_some()
        || target.query().is_some()
        || target.fragment().is_some()
        || !target.username().is_empty()
        || target.password().is_some()
        || !is_apple_device_path(target.path())
    {
        return None;
    }
    let raw_headers = obj.get("headers")?.as_object()?;
    let mut headers = BTreeMap::new();
    for (name, val) in raw_headers {
        if !APNS_HEADERS.contains(&name.as_str()) {
            return None;
        }
        headers.insert(name.clone(), val.as_str()?.to_owned());
    }
    Some(ValidatedEnvelope {
        url: raw_url.to_owned(),
        headers,
        body: body.to_owned(),
    })
}

fn is_apple_device_path(path: &str) -> bool {
    let Some(token) = path.strip_prefix("/3/device/") else {
        return false;
    };
    (2..=200).contains(&token.len())
        && token.len().is_multiple_of(2)
        && token.bytes().all(|b| b.is_ascii_hexdigit())
}
