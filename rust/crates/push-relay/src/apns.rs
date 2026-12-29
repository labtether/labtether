//! APNs provider-token (ES256 JWT) authentication and delivery.
//!
//! No payload, device token, signing key, or JWT is ever logged.

use std::collections::BTreeMap;

use data_encoding::BASE64;
use serde::Serialize;
use serde_json::Value;

use crate::egress;
use crate::encoding::base64url_encode;
use crate::registrations::Registration;
use crate::runtime::{Env, OutboundRequest, OutboundResponse, RelayRuntime};
use crate::validate::{Environment, PushInput, PushType};

const APNS_PROD_HOST: &str = "https://api.push.apple.com";
const APNS_SANDBOX_HOST: &str = "https://api.sandbox.push.apple.com";
const LIVEACTIVITY_TOPIC_SUFFIX: &str = ".push-type.liveactivity";
pub const APNS_TIMEOUT_MS: u64 = 10_000;

/// Every isolate derives `iat` from the same 50-minute epoch so tokens are never
/// refreshed inside Apple's 20-minute floor and never exceed the 60-minute cap.
pub const JWT_EPOCH_SECONDS: i64 = 50 * 60;

/// Validated APNs configuration (omits `Debug` so the `.p8` key never reaches logs).
#[derive(Clone)]
pub struct ApnsConfig {
    pub team_id: String,
    pub key_id: String,
    pub topic: String,
    pub private_key: String,
}

/// Isolate-scoped cache holding the parsed PKCS#8 DER key and current-epoch ES256 JWT.
#[derive(Clone, Default)]
pub struct JwtCache {
    pem: Option<String>,
    pkcs8_der: Option<Vec<u8>>,
    identity: Option<String>,
    epoch: Option<i64>,
    jwt: Option<String>,
}

impl JwtCache {
    pub fn clear(&mut self) {
        self.pem = None;
        self.pkcs8_der = None;
        self.identity = None;
        self.epoch = None;
        self.jwt = None;
    }
}

/// Result of attempting to send one push notification to APNs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SendResult {
    Sent { apns_id: Option<String> },
    Unregistered,
    Rejected { status: u16, reason: String },
    Unreachable,
    Misconfigured,
}

#[derive(Serialize)]
struct JwtHeader<'a> {
    alg: &'static str,
    kid: &'a str,
}

#[derive(Serialize)]
struct JwtClaims<'a> {
    iss: &'a str,
    iat: i64,
}

/// Returns validated APNs configuration, or `None` when any setting is missing or malformed.
pub fn apns_config(env: &Env) -> Option<ApnsConfig> {
    let team_id = env.apns_team_id.as_deref().unwrap_or("").trim();
    let key_id = env.apns_key_id.as_deref().unwrap_or("").trim();
    let topic = env.apns_topic.as_deref().unwrap_or("").trim();
    let private_key = env.apns_private_key.as_deref().unwrap_or("");
    if !is_apple_id(team_id)
        || !is_apple_id(key_id)
        || !is_topic(topic)
        || topic.ends_with(LIVEACTIVITY_TOPIC_SUFFIX)
        || private_key.trim().is_empty()
    {
        return None;
    }
    Some(ApnsConfig {
        team_id: team_id.to_owned(),
        key_id: key_id.to_owned(),
        topic: topic.to_owned(),
        private_key: private_key.to_owned(),
    })
}

fn is_apple_id(value: &str) -> bool {
    value.len() == 10 && value.bytes().all(|b| b.is_ascii_alphanumeric())
}

fn is_topic(value: &str) -> bool {
    let mut segments = value.split('.');
    let mut count = 0usize;
    for seg in &mut segments {
        if seg.is_empty() || !seg.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
            return false;
        }
        count += 1;
    }
    count >= 2
}

fn is_reason_code(value: &str) -> bool {
    (1..=64).contains(&value.len()) && value.bytes().all(|b| b.is_ascii_alphabetic())
}

fn is_apns_uuid(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.len() != 36 {
        return false;
    }
    for (idx, &b) in bytes.iter().enumerate() {
        let hyphen = matches!(idx, 8 | 13 | 18 | 23);
        if hyphen {
            if b != b'-' {
                return false;
            }
        } else if !b.is_ascii_hexdigit() {
            return false;
        }
    }
    true
}

/// Decodes a `.p8` PKCS#8 PEM private key into DER bytes.
///
/// Tolerates literal `\n` escapes from single-line secret pastes; rejects SEC1
/// `EC PRIVATE KEY` blocks or invalid base64.
pub fn pem_to_pkcs8(pem: &str) -> Result<Vec<u8>, &'static str> {
    let unescaped = pem.replace("\\n", "\n");
    let stripped = unescaped
        .replace("-----BEGIN PRIVATE KEY-----", "")
        .replace("-----END PRIVATE KEY-----", "");
    let compact: String = stripped.chars().filter(|c| !c.is_whitespace()).collect();
    if compact.is_empty() {
        return Err("APNs private key is not a PKCS#8 PEM");
    }
    BASE64
        .decode(compact.as_bytes())
        .map_err(|_| "APNs private key is not a PKCS#8 PEM")
}

/// Returns the cached ES256 provider JWT for the current 50-minute epoch, signing a
/// fresh one when the key, identity, or epoch changes.
pub async fn provider_token(
    config: &ApnsConfig,
    now_ms: i64,
    runtime: &dyn RelayRuntime,
    cache: &mut JwtCache,
) -> Result<String, String> {
    let epoch = now_ms.div_euclid(1000).div_euclid(JWT_EPOCH_SECONDS);
    let identity = format!("{}:{}", config.team_id, config.key_id);
    if cache.pem.as_deref() == Some(config.private_key.as_str())
        && cache.identity.as_deref() == Some(identity.as_str())
        && cache.epoch == Some(epoch)
        && let Some(jwt) = cache.jwt.as_ref()
    {
        return Ok(jwt.clone());
    }

    let pkcs8_der = if cache.pem.as_deref() == Some(config.private_key.as_str())
        && let Some(der) = cache.pkcs8_der.as_ref()
    {
        der.clone()
    } else {
        let der = pem_to_pkcs8(&config.private_key).map_err(str::to_owned)?;
        cache.pem = Some(config.private_key.clone());
        cache.pkcs8_der = Some(der.clone());
        cache.jwt = None;
        der
    };

    let header_json = serde_json::to_vec(&JwtHeader {
        alg: "ES256",
        kid: &config.key_id,
    })
    .map_err(|e| e.to_string())?;
    let claims_json = serde_json::to_vec(&JwtClaims {
        iss: &config.team_id,
        iat: epoch * JWT_EPOCH_SECONDS,
    })
    .map_err(|e| e.to_string())?;
    let signing_input = format!(
        "{}.{}",
        base64url_encode(&header_json),
        base64url_encode(&claims_json)
    );
    let sig = runtime
        .sign_es256(&pkcs8_der, signing_input.as_bytes())
        .await?;
    if sig.len() != 64 {
        return Err("ES256 signature must be 64 raw bytes".to_owned());
    }
    let jwt = format!("{signing_input}.{}", base64url_encode(&sig));
    cache.identity = Some(identity);
    cache.epoch = Some(epoch);
    cache.jwt = Some(jwt.clone());
    Ok(jwt)
}

/// Returns whether APNs proved the device token is permanently unusable for this topic.
pub fn is_permanent_token_rejection(status: u16, reason: &str) -> bool {
    status == 410
        || (status == 400 && matches!(reason, "BadDeviceToken" | "DeviceTokenNotForTopic"))
}

fn read_reason(response: &OutboundResponse) -> String {
    if response.body.len() > 1024 {
        return "Unknown".to_owned();
    }
    let Ok(Value::Object(map)) = serde_json::from_str::<Value>(&response.body) else {
        return "Unknown".to_owned();
    };
    match map.get("reason").and_then(Value::as_str) {
        Some(reason) if is_reason_code(reason) => reason.to_owned(),
        _ => "Unknown".to_owned(),
    }
}

/// Parameters for sending one APNs push notification.
pub struct SendRequest<'a> {
    pub config: &'a ApnsConfig,
    pub registration: &'a Registration,
    pub push: &'a PushInput,
    pub now_ms: i64,
    pub via_egress: bool,
    pub env: &'a Env,
}

/// Sends one push notification to APNs (directly or over the signed egress hop).
pub async fn send_push(
    req: SendRequest<'_>,
    runtime: &dyn RelayRuntime,
    cache: &mut JwtCache,
) -> SendResult {
    let SendRequest {
        config,
        registration,
        push,
        now_ms,
        via_egress,
        env,
    } = req;
    let Ok(jwt) = provider_token(config, now_ms, runtime, cache).await else {
        // Never log the key or parser error detail.
        runtime.log_error("push-relay: APNs signing key could not be loaded");
        return SendResult::Misconfigured;
    };
    let topic = match push.push_type {
        PushType::Liveactivity => format!("{}{LIVEACTIVITY_TOPIC_SUFFIX}", config.topic),
        PushType::Alert | PushType::Background => config.topic.clone(),
    };
    let mut headers = BTreeMap::from([
        ("authorization".to_owned(), format!("bearer {jwt}")),
        ("apns-topic".to_owned(), topic),
        (
            "apns-push-type".to_owned(),
            push.push_type.as_str().to_owned(),
        ),
        ("apns-priority".to_owned(), push.priority.to_string()),
        ("content-type".to_owned(), "application/json".to_owned()),
    ]);
    if let Some(expiration) = push.expiration {
        headers.insert("apns-expiration".to_owned(), expiration.to_string());
    }
    if let Some(collapse_id) = &push.collapse_id {
        headers.insert("apns-collapse-id".to_owned(), collapse_id.clone());
    }

    let host = match registration.environment {
        Environment::Production => APNS_PROD_HOST,
        Environment::Sandbox => APNS_SANDBOX_HOST,
    };
    let outbound = OutboundRequest {
        url: format!("{host}/3/device/{}", registration.token),
        method: "POST".to_owned(),
        headers,
        body: push.payload_json.clone(),
        timeout_ms: APNS_TIMEOUT_MS,
    };
    let response = if via_egress {
        egress::forward_push(outbound, env, runtime, now_ms).await
    } else {
        runtime.fetch_outbound(outbound).await
    };
    let Ok(response) = response else {
        // Error text can contain the device URL, which holds the token.
        return SendResult::Unreachable;
    };

    if response.status == 200 {
        let apns_id = response
            .header("apns-id")
            .filter(|id| is_apns_uuid(id))
            .map(str::to_owned);
        return SendResult::Sent { apns_id };
    }
    let reason = read_reason(&response);
    if is_permanent_token_rejection(response.status, &reason) {
        return SendResult::Unregistered;
    }
    SendResult::Rejected {
        status: response.status,
        reason,
    }
}
