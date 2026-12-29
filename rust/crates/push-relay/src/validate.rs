//! Strict request validation.
//!
//! Validators never echo input back: failures report only a constant error code and
//! the offending field name.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

pub const MAX_ALERT_PAYLOAD_BYTES: usize = 4096;
pub const MAX_LIVEACTIVITY_PAYLOAD_BYTES: usize = 5120;
// 9999-12-31T23:59:59Z, matching the Hub's upper bound for apns-expiration.
const MAX_EXPIRATION: u64 = 253_402_300_799;

const REGISTRATION_FIELDS: &[&str] = &["token", "kind", "environment"];
const PUSH_FIELDS: &[&str] = &[
    "registration_id",
    "push_type",
    "priority",
    "expiration",
    "collapse_id",
    "payload",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Alert,
    Liveactivity,
}

impl Kind {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "alert" => Some(Self::Alert),
            "liveactivity" => Some(Self::Liveactivity),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Environment {
    Production,
    Sandbox,
}

impl Environment {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "production" => Some(Self::Production),
            "sandbox" => Some(Self::Sandbox),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PushType {
    Alert,
    Background,
    Liveactivity,
}

impl PushType {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "alert" => Some(Self::Alert),
            "background" => Some(Self::Background),
            "liveactivity" => Some(Self::Liveactivity),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Alert => "alert",
            Self::Background => "background",
            Self::Liveactivity => "liveactivity",
        }
    }
}

/// Validated registration payload (omits `Debug` so APNs tokens never reach logs).
#[derive(Clone, PartialEq, Eq)]
pub struct RegistrationInput {
    pub token: String,
    pub kind: Kind,
    pub environment: Environment,
}

/// Validated push request (omits `Debug` so bearer ids and payloads never reach logs).
#[derive(Clone, PartialEq, Eq)]
pub struct PushInput {
    pub registration_id: String,
    pub push_type: PushType,
    pub priority: u8,
    pub expiration: Option<u64>,
    pub collapse_id: Option<String>,
    pub payload_json: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidationError {
    pub status: u16,
    pub error: &'static str,
    pub field: Option<&'static str>,
}

fn invalid(field: &'static str) -> ValidationError {
    ValidationError {
        status: 400,
        error: "invalid_request",
        field: Some(field),
    }
}

fn has_only_fields(object: &Map<String, Value>, allowed: &[&str]) -> bool {
    object.keys().all(|key| allowed.contains(&key.as_str()))
}

/// Matches 32 random bytes encoded as unpadded base64url (43 chars).
pub fn is_registration_id(value: &str) -> bool {
    value.len() == 43
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// Matches 1..=100 bytes rendered as lowercase hexadecimal.
pub fn is_device_token(value: &str) -> bool {
    (2..=200).contains(&value.len())
        && value.len().is_multiple_of(2)
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Matches 1..=64 printable ASCII bytes (`0x20..=0x7e`).
fn is_collapse_id(value: &str) -> bool {
    (1..=64).contains(&value.len()) && value.bytes().all(|b| (0x20..=0x7e).contains(&b))
}

/// Returns whether a registration kind may receive `push_type`.
pub fn is_compatible_push_type(kind: Kind, push_type: PushType) -> bool {
    match kind {
        Kind::Alert => matches!(push_type, PushType::Alert | PushType::Background),
        Kind::Liveactivity => matches!(push_type, PushType::Liveactivity),
    }
}

/// Validates `POST /v1/registrations`, normalizing hex tokens to lowercase.
pub fn validate_registration(body: &Value) -> Result<RegistrationInput, ValidationError> {
    let Some(obj) = body.as_object() else {
        return Err(invalid("body"));
    };
    if !has_only_fields(obj, REGISTRATION_FIELDS) {
        return Err(invalid("body"));
    }
    let token = obj
        .get("token")
        .and_then(Value::as_str)
        .map(str::to_ascii_lowercase)
        .filter(|t| is_device_token(t))
        .ok_or_else(|| invalid("token"))?;
    let kind = obj
        .get("kind")
        .and_then(Value::as_str)
        .and_then(Kind::parse)
        .ok_or_else(|| invalid("kind"))?;
    let environment = obj
        .get("environment")
        .and_then(Value::as_str)
        .and_then(Environment::parse)
        .ok_or_else(|| invalid("environment"))?;
    Ok(RegistrationInput {
        token,
        kind,
        environment,
    })
}

/// Validates `POST /v1/push` and serializes `payload` once for exact APNs size checks.
pub fn validate_push(body: &Value) -> Result<PushInput, ValidationError> {
    let Some(obj) = body.as_object() else {
        return Err(invalid("body"));
    };
    if !has_only_fields(obj, PUSH_FIELDS) {
        return Err(invalid("body"));
    }
    let registration_id = obj
        .get("registration_id")
        .and_then(Value::as_str)
        .filter(|id| is_registration_id(id))
        .ok_or_else(|| invalid("registration_id"))?
        .to_owned();
    let push_type = obj
        .get("push_type")
        .and_then(Value::as_str)
        .and_then(PushType::parse)
        .ok_or_else(|| invalid("push_type"))?;

    let priority = match obj.get("priority").and_then(strict_u64) {
        Some(5) => 5u8,
        Some(10) => 10u8,
        _ => return Err(invalid("priority")),
    };
    // Apple rejects background pushes sent with priority 10.
    if push_type == PushType::Background && priority != 5 {
        return Err(invalid("priority"));
    }

    let expiration = match obj.get("expiration") {
        None => None,
        Some(val) => {
            let secs = strict_u64(val)
                .filter(|&n| n <= MAX_EXPIRATION)
                .ok_or_else(|| invalid("expiration"))?;
            Some(secs)
        }
    };
    let collapse_id = match obj.get("collapse_id") {
        None => None,
        Some(val) => {
            let id = val
                .as_str()
                .filter(|s| is_collapse_id(s))
                .ok_or_else(|| invalid("collapse_id"))?;
            Some(id.to_owned())
        }
    };

    let Some(payload) = obj.get("payload").and_then(Value::as_object) else {
        return Err(invalid("payload"));
    };
    if !payload.get("aps").is_some_and(Value::is_object) {
        return Err(invalid("payload"));
    }
    let payload_json = serde_json::to_string(payload).map_err(|_| invalid("payload"))?;
    let limit = match push_type {
        PushType::Liveactivity => MAX_LIVEACTIVITY_PAYLOAD_BYTES,
        PushType::Alert | PushType::Background => MAX_ALERT_PAYLOAD_BYTES,
    };
    if payload_json.len() > limit {
        return Err(ValidationError {
            status: 413,
            error: "payload_too_large",
            field: Some("payload"),
        });
    }

    Ok(PushInput {
        registration_id,
        push_type,
        priority,
        expiration,
        collapse_id,
        payload_json,
    })
}

/// Accepts only JSON unsigned integers (rejecting floats like `1.5` or `5.0`, negatives, and strings).
fn strict_u64(value: &Value) -> Option<u64> {
    let n = value.as_number()?;
    if n.is_f64() {
        return None;
    }
    n.as_u64()
}
