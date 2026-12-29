//! Pure-Rust LabTether APNs push relay core.
//!
//! Lets self-hosted LabTether Hubs send push notifications and Live Activity updates
//! to the official iOS app without holding Apple's APNs private key.

pub mod apns;
pub mod egress;
pub mod encoding;
pub mod http;
pub mod registrations;
pub mod runtime;
pub mod validate;

use serde_json::json;
use url::Url;

use crate::apns::{JwtCache, SendRequest, SendResult, apns_config, send_push};
use crate::egress::{EGRESS_PATH, egress_configured, handle_egress, url_origin};
use crate::http::{
    MAX_BODY_BYTES, error_response, json_response, method_not_allowed, no_content, read_json_body,
};
use crate::registrations::{
    create_registration, delete_registration, load_registration, registration_key,
    schedule_refresh_if_stale,
};
use crate::runtime::{BodyReader, Env, IncomingRequest, LimiterKind, RelayResponse, RelayRuntime};
use crate::validate::{
    ValidationError, is_compatible_push_type, is_registration_id, validate_push,
    validate_registration,
};

/// Top-level Cloudflare Worker entry point (mirrors `worker.js`).
///
/// Routes `/_internal/apns` to the HMAC-verified egress handler, and routes public API
/// requests through `handle_request` using the signed egress hop when arriving via a
/// custom domain rather than `APNS_EGRESS_ORIGIN`.
pub async fn handle_worker_fetch(
    request: &IncomingRequest,
    body: &dyn BodyReader,
    env: &Env,
    runtime: &dyn RelayRuntime,
    jwt_cache: &mut JwtCache,
) -> RelayResponse {
    let Ok(url) = Url::parse(&request.url) else {
        return error_response(404, "not_found", &[]);
    };
    if url.path() == EGRESS_PATH {
        return handle_egress(request, body, env, runtime).await;
    }
    let direct = env
        .apns_egress_origin
        .as_deref()
        .is_some_and(|origin| url_origin(&url) == origin);
    if !direct && url.path() == "/v1/push" && !egress_configured(env) {
        return error_response(503, "not_configured", &[]);
    }
    handle_request(request, body, env, runtime, jwt_cache, !direct).await
}

/// Public HTTP API router (`/v1/health`, `/v1/registrations`, `/v1/registrations/:id`, `/v1/push`).
pub async fn handle_request(
    request: &IncomingRequest,
    body: &dyn BodyReader,
    env: &Env,
    runtime: &dyn RelayRuntime,
    jwt_cache: &mut JwtCache,
    via_egress: bool,
) -> RelayResponse {
    let Ok(url) = Url::parse(&request.url) else {
        return error_response(404, "not_found", &[]);
    };
    let path = url.path();
    let method = request.method.as_str();

    if path == "/v1/health" {
        return if method == "GET" {
            json_response(200, &json!({ "ok": true }), &[])
        } else {
            method_not_allowed(&["GET"])
        };
    }
    if path == "/v1/registrations" {
        return if method == "POST" {
            register(request, body, runtime).await
        } else {
            method_not_allowed(&["POST"])
        };
    }
    if let Some(id) = registration_id_path(path) {
        return if method == "DELETE" {
            unregister(request, id, runtime).await
        } else {
            method_not_allowed(&["DELETE"])
        };
    }
    if path == "/v1/push" {
        return if method == "POST" {
            push(request, body, env, runtime, jwt_cache, via_egress).await
        } else {
            method_not_allowed(&["POST"])
        };
    }
    error_response(404, "not_found", &[])
}

fn registration_id_path(path: &str) -> Option<&str> {
    let rest = path.strip_prefix("/v1/registrations/")?;
    (!rest.is_empty() && !rest.contains('/')).then_some(rest)
}

/// Rate-limit key for the caller. IPv6 clients are grouped by `/64` so a single
/// subscriber cannot bypass limits by rotating interface identifiers.
pub fn client_key(cf_connecting_ip: Option<&str>) -> String {
    let ip = cf_connecting_ip.unwrap_or("").trim().to_ascii_lowercase();
    if !ip.contains(':') {
        return format!("ip:{}", if ip.is_empty() { "unknown" } else { &ip });
    }
    let groups: Vec<&str> = match ip.split_once("::") {
        None => ip.split(':').collect(),
        Some((head, tail)) => {
            let head_parts: Vec<&str> = if head.is_empty() {
                Vec::new()
            } else {
                head.split(':').collect()
            };
            let tail_parts: Vec<&str> = if tail.is_empty() {
                Vec::new()
            } else {
                tail.split(':').collect()
            };
            let missing = 8usize.saturating_sub(head_parts.len() + tail_parts.len());
            let mut full = Vec::with_capacity(head_parts.len() + missing + tail_parts.len());
            full.extend(head_parts);
            full.extend(std::iter::repeat_n("0", missing));
            full.extend(tail_parts);
            full
        }
    };
    let prefix: Vec<&str> = groups
        .into_iter()
        .take(4)
        .map(|group| {
            let trimmed = group.trim_start_matches('0');
            if trimmed.is_empty() { "0" } else { trimmed }
        })
        .collect();
    format!("ip6:{}::/64", prefix.join(":"))
}

async fn enforce_limit(
    runtime: &dyn RelayRuntime,
    limiter: LimiterKind,
    key: &str,
) -> Option<RelayResponse> {
    match runtime.rate_limit(limiter, key).await {
        Ok(None) => Some(error_response(503, "not_configured", &[])),
        Ok(Some(true)) => None,
        Ok(Some(false)) => Some(error_response(
            429,
            "rate_limited",
            &[("retry-after", "60")],
        )),
        Err(_) => {
            runtime.log_error("push-relay: unhandled error");
            Some(error_response(500, "internal", &[]))
        }
    }
}

fn invalid_response(err: ValidationError) -> RelayResponse {
    json_response(
        err.status,
        &json!({ "error": err.error, "field": err.field }),
        &[],
    )
}

async fn register(
    request: &IncomingRequest,
    body: &dyn BodyReader,
    runtime: &dyn RelayRuntime,
) -> RelayResponse {
    let key = client_key(request.header("cf-connecting-ip"));
    if let Some(resp) = enforce_limit(runtime, LimiterKind::Register, &key).await {
        return resp;
    }
    let (_, value) = match read_json_body(request, body, MAX_BODY_BYTES).await {
        Ok(res) => res,
        Err(resp) => return resp,
    };
    let parsed = match validate_registration(&value) {
        Ok(parsed) => parsed,
        Err(err) => return invalid_response(err),
    };
    let now_secs = runtime.now_ms().div_euclid(1000);
    match create_registration(runtime, &parsed, now_secs).await {
        Ok(id) => json_response(201, &json!({ "registration_id": id }), &[]),
        Err(_) => {
            runtime.log_error("push-relay: unhandled error");
            error_response(500, "internal", &[])
        }
    }
}

async fn unregister(
    request: &IncomingRequest,
    registration_id: &str,
    runtime: &dyn RelayRuntime,
) -> RelayResponse {
    let caller = client_key(request.header("cf-connecting-ip"));
    if let Some(resp) = enforce_limit(runtime, LimiterKind::Register, &caller).await {
        return resp;
    }
    if !is_registration_id(registration_id) {
        return json_response(
            400,
            &json!({ "error": "invalid_request", "field": "registration_id" }),
            &[],
        );
    }
    let key = registration_key(registration_id);
    if delete_registration(runtime, &key).await.is_err() {
        runtime.log_error("push-relay: unhandled error");
        return error_response(500, "internal", &[]);
    }
    no_content()
}

async fn push(
    request: &IncomingRequest,
    body: &dyn BodyReader,
    env: &Env,
    runtime: &dyn RelayRuntime,
    jwt_cache: &mut JwtCache,
    via_egress: bool,
) -> RelayResponse {
    // Check per-caller IP limit before reading the body or touching KV.
    let caller = client_key(request.header("cf-connecting-ip"));
    if let Some(resp) = enforce_limit(runtime, LimiterKind::PushIp, &caller).await {
        return resp;
    }
    let (_, value) = match read_json_body(request, body, MAX_BODY_BYTES).await {
        Ok(res) => res,
        Err(resp) => return resp,
    };
    let parsed = match validate_push(&value) {
        Ok(parsed) => parsed,
        Err(err) => return invalid_response(err),
    };
    let Some(config) = apns_config(env) else {
        return error_response(503, "not_configured", &[]);
    };

    let key = registration_key(&parsed.registration_id);
    // Keyed by SHA-256 hash so the bearer id never reaches rate-limit analytics.
    if let Some(resp) = enforce_limit(
        runtime,
        LimiterKind::PushRegistration,
        &format!("push:{key}"),
    )
    .await
    {
        return resp;
    }
    let registration = match load_registration(runtime, &key).await {
        Ok(Some(reg)) => reg,
        Ok(None) => return error_response(404, "unknown_registration", &[]),
        Err(_) => {
            runtime.log_error("push-relay: unhandled error");
            return error_response(500, "internal", &[]);
        }
    };
    if !is_compatible_push_type(registration.kind, parsed.push_type) {
        return error_response(400, "push_type_mismatch", &[]);
    }

    let now_ms = runtime.now_ms();
    match send_push(
        SendRequest {
            config: &config,
            registration: &registration,
            push: &parsed,
            now_ms,
            via_egress,
            env,
        },
        runtime,
        jwt_cache,
    )
    .await
    {
        SendResult::Sent { apns_id } => {
            schedule_refresh_if_stale(runtime, &key, &registration, now_ms.div_euclid(1000));
            json_response(200, &json!({ "ok": true, "apns_id": apns_id }), &[])
        }
        SendResult::Unregistered => {
            if delete_registration(runtime, &key).await.is_err() {
                runtime.log_error("push-relay: unhandled error");
                return error_response(500, "internal", &[]);
            }
            error_response(410, "unregistered", &[])
        }
        SendResult::Rejected { reason, .. } => json_response(
            502,
            &json!({ "error": "apns_error", "reason": reason }),
            &[],
        ),
        SendResult::Misconfigured => error_response(503, "not_configured", &[]),
        SendResult::Unreachable => error_response(502, "apns_unreachable", &[]),
    }
}
