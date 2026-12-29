//! Registration storage in Workers KV.
//!
//! KV keys store `reg:` + hex(SHA-256(id)), never the bearer registration id itself,
//! so a KV dump cannot yield usable push ids. No push payload is ever stored.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::encoding::{base64url_encode, sha256_hex};
use crate::runtime::RelayRuntime;
use crate::validate::{Environment, Kind, RegistrationInput, is_device_token};

const KEY_PREFIX: &str = "reg:";
const DAY_SECONDS: u64 = 86_400;
const MAX_SAFE_INTEGER: i64 = (1i64 << 53) - 1;

/// Live Activity push tokens expire after 24 hours.
pub const LIVEACTIVITY_TTL_SECONDS: u64 = DAY_SECONDS;
/// Alert registrations expire after 400 days without a successful push.
pub const ALERT_TTL_SECONDS: u64 = 400 * DAY_SECONDS;
/// Alert registrations refresh their TTL at most once every 30 days.
pub const ALERT_REFRESH_AFTER_SECONDS: i64 = 30 * (DAY_SECONDS as i64);

/// Stored KV record (omits `Debug` so APNs tokens never reach logs).
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Registration {
    pub token: String,
    pub kind: Kind,
    pub environment: Environment,
    pub created_at: i64,
    pub refreshed_at: i64,
}

/// Generates 32 random bytes encoded as unpadded base64url (43 characters).
pub fn new_registration_id(runtime: &dyn RelayRuntime) -> Result<String, String> {
    let mut bytes = [0u8; 32];
    runtime.random_bytes(&mut bytes)?;
    Ok(base64url_encode(&bytes))
}

/// Computes the KV key for a registration id: `reg:` + lowercase hex(SHA-256(id)).
pub fn registration_key(registration_id: &str) -> String {
    format!("{KEY_PREFIX}{}", sha256_hex(registration_id.as_bytes()))
}

pub fn ttl_for(kind: Kind) -> u64 {
    match kind {
        Kind::Liveactivity => LIVEACTIVITY_TTL_SECONDS,
        Kind::Alert => ALERT_TTL_SECONDS,
    }
}

/// Creates a new registration in KV and returns its bearer `registration_id`.
pub async fn create_registration(
    runtime: &dyn RelayRuntime,
    input: &RegistrationInput,
    now_seconds: i64,
) -> Result<String, String> {
    let registration_id = new_registration_id(runtime)?;
    let key = registration_key(&registration_id);
    let record = Registration {
        token: input.token.clone(),
        kind: input.kind,
        environment: input.environment,
        created_at: now_seconds,
        refreshed_at: now_seconds,
    };
    let serialized = serde_json::to_string(&record).map_err(|e| e.to_string())?;
    runtime
        .kv_put(&key, &serialized, ttl_for(record.kind))
        .await?;
    Ok(registration_id)
}

/// Loads and validates a registration from KV, treating malformed records as missing.
pub async fn load_registration(
    runtime: &dyn RelayRuntime,
    key: &str,
) -> Result<Option<Registration>, String> {
    let Some(raw) = runtime.kv_get(key).await? else {
        return Ok(None);
    };
    let Ok(Value::Object(map)) = serde_json::from_str::<Value>(&raw) else {
        return Ok(None);
    };
    let Some(token) = map
        .get("token")
        .and_then(Value::as_str)
        .filter(|t| is_device_token(t))
    else {
        return Ok(None);
    };
    let Some(kind) = map
        .get("kind")
        .and_then(Value::as_str)
        .and_then(Kind::parse)
    else {
        return Ok(None);
    };
    let Some(environment) = map
        .get("environment")
        .and_then(Value::as_str)
        .and_then(Environment::parse)
    else {
        return Ok(None);
    };
    let Some(created_at) = map.get("created_at").and_then(safe_i64) else {
        return Ok(None);
    };
    let refreshed_at = map
        .get("refreshed_at")
        .and_then(safe_i64)
        .unwrap_or(created_at);
    Ok(Some(Registration {
        token: token.to_owned(),
        kind,
        environment,
        created_at,
        refreshed_at,
    }))
}

/// Deletes a registration key from KV.
pub async fn delete_registration(runtime: &dyn RelayRuntime, key: &str) -> Result<(), String> {
    runtime.kv_delete(key).await
}

/// Schedules a sliding TTL refresh for stale alert registrations via `ctx.waitUntil`.
pub fn schedule_refresh_if_stale(
    runtime: &dyn RelayRuntime,
    key: &str,
    record: &Registration,
    now_seconds: i64,
) -> bool {
    if record.kind != Kind::Alert {
        return false;
    }
    if now_seconds.saturating_sub(record.refreshed_at) < ALERT_REFRESH_AFTER_SECONDS {
        return false;
    }
    let updated = Registration {
        refreshed_at: now_seconds,
        ..record.clone()
    };
    let Ok(serialized) = serde_json::to_string(&updated) else {
        return false;
    };
    runtime.wait_until_refresh(key.to_owned(), serialized, ALERT_TTL_SECONDS);
    true
}

fn safe_i64(value: &Value) -> Option<i64> {
    let n = value.as_number()?;
    if n.is_f64() {
        return None;
    }
    let i = n.as_i64()?;
    ((-MAX_SAFE_INTEGER)..=MAX_SAFE_INTEGER)
        .contains(&i)
        .then_some(i)
}
