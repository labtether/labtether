//! Post-quantum HTTPS forwarder (`PUSH_RELAY_URL`) to `services/push-relay`.

use std::fmt;
use std::time::Duration;

use http::header::CONTENT_TYPE;
use http::{Method, Request, StatusCode};
use http_body_util::{BodyExt, Full, Limited};
use hyper::body::Bytes;
use serde_json::{Value, json};
use tokio::time::timeout;

use crate::http_util::{PqHttpClient, build_pq_https_client};

/// The relay that belongs to the iPhone app, as in LabTether 2.x.
const OFFICIAL_RELAY: &str = "https://push.labtether.com";
const RELAY_TIMEOUT: Duration = Duration::from_secs(10);
/// The relay answers with one short line of JSON.
const LONGEST_ANSWER: usize = 4 * 1024;
const NOT_ACCEPTED: &str = "The push service did not take the message.";

/// What kind of push it is, which decides how the phone shows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PushType {
    Alert,
    LiveActivity,
}

/// One push for one registration.
#[derive(Debug, Clone, Copy)]
pub struct Push<'a> {
    pub registration_id: &'a str,
    pub push_type: PushType,
    /// A later push with the same ID replaces this one on the phone.
    pub collapse_id: Option<&'a str>,
    /// Apple keeps the push for a phone that is off until then.
    pub expires_unix: Option<i64>,
    pub payload: &'a Value,
}

/// Outcome of forwarding a notification to `services/push-relay`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PushRelayOutcome {
    /// The relay said that Apple took it.
    pub delivered: bool,
    pub status_code: Option<u16>,
    /// The relay or Apple does not know this phone any more.
    pub unregistered: bool,
    /// Trying again soon does not help.
    pub refused: bool,
    /// Why it was not delivered, as a sentence for a person.
    pub error: Option<String>,
}

impl PushRelayOutcome {
    fn refused(error: &str) -> Self {
        Self {
            refused: true,
            ..Self::for_now(error)
        }
    }

    fn for_now(error: impl Into<String>) -> Self {
        Self {
            error: Some(error.into()),
            ..Self::default()
        }
    }
}

/// HTTPS forwarder to `services/push-relay` using `rustls` + `aws-lc-rs`.
#[derive(Clone)]
pub struct PushRelayForwarder {
    base_url: String,
    http: PqHttpClient,
}

impl fmt::Debug for PushRelayForwarder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PushRelayForwarder")
            .field("base_url", &self.base_url)
            .finish()
    }
}

impl PushRelayForwarder {
    /// Reads `PUSH_RELAY_URL` or `LABTETHER_PUSH_RELAY_URL` from the environment. Without them
    /// it is the relay of the official app. Returns `None` when set to nothing or `"off"`.
    pub fn from_env() -> Option<Self> {
        let set = std::env::var("PUSH_RELAY_URL")
            .or_else(|_| std::env::var("LABTETHER_PUSH_RELAY_URL"))
            .ok();
        let url = set.as_deref().unwrap_or(OFFICIAL_RELAY).trim();
        if url.is_empty() || url.eq_ignore_ascii_case("off") {
            return None;
        }
        Self::new(url, false, None)
            .inspect_err(|err| eprintln!("labtether-hub: push to iPhones is off: {err}"))
            .ok()
    }

    /// Creates a push relay forwarder validating `https://` URL constraints.
    pub fn new(base_url: &str, strict_pq: bool, ca_pem: Option<&str>) -> Result<Self, String> {
        let normalized = validate_relay_url(base_url)?;
        let http = build_pq_https_client(strict_pq, false, ca_pem)?;
        Ok(Self {
            base_url: normalized,
            http,
        })
    }

    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    /// Sends an alert or Live Activity payload to `{relay}/v1/push` over HTTPS.
    pub async fn send_push(&self, push: &Push<'_>) -> PushRelayOutcome {
        let push_type = match push.push_type {
            PushType::Alert => "alert",
            PushType::LiveActivity => "liveactivity",
        };
        let mut body = json!({
            "registration_id": push.registration_id,
            "push_type": push_type,
            "priority": 10,
            "payload": push.payload,
        });
        if let Some(id) = push.collapse_id {
            body["collapse_id"] = id.into();
        }
        if let Some(unix) = push.expires_unix {
            body["expiration"] = unix.into();
        }
        let request = Request::builder()
            .method(Method::POST)
            .uri(format!("{}/v1/push", self.base_url))
            .header(CONTENT_TYPE, "application/json")
            .body(Full::new(Bytes::from(body.to_string())));
        let Ok(request) = request else {
            return PushRelayOutcome::refused(NOT_ACCEPTED);
        };
        let host = self.base_url.trim_start_matches("https://");
        let answer = timeout(RELAY_TIMEOUT, async {
            let response = self.http.request(request).await.ok()?;
            let status = response.status();
            let said = Limited::new(response.into_body(), LONGEST_ANSWER);
            let said = said.collect().await.ok()?.to_bytes();
            let said: Value = serde_json::from_slice(&said).unwrap_or_default();
            Some((status, said))
        });
        match answer.await {
            Ok(Some((status, said))) => understand(status, &said, host),
            Ok(None) | Err(_) => PushRelayOutcome::for_now(format!("No answer from {host}.")),
        }
    }
}

/// Reads the answer of the relay. Its README lists the error codes.
fn understand(status: StatusCode, said: &Value, host: &str) -> PushRelayOutcome {
    let code = said["error"].as_str();
    let outcome = match (status, code) {
        (StatusCode::OK, _) if said["ok"] == true => PushRelayOutcome {
            delivered: true,
            ..PushRelayOutcome::default()
        },
        // Any other 404 comes from a wrong address and says nothing about the phone.
        (_, Some("unknown_registration" | "unregistered")) => PushRelayOutcome {
            unregistered: true,
            ..PushRelayOutcome::refused("This iPhone no longer takes messages from the Hub.")
        },
        (_, Some("apns_error")) => {
            let reason = said["reason"].as_str().unwrap_or("no reason");
            eprintln!(
                "labtether-hub: Apple refused a push: {}",
                reason.escape_debug()
            );
            PushRelayOutcome::refused("Apple did not take the message.")
        }
        (_, Some("apns_unreachable")) => {
            PushRelayOutcome::for_now("The push service has no connection to Apple.")
        }
        (_, Some("not_configured")) => {
            PushRelayOutcome::refused("The push service is not set up to send to Apple.")
        }
        (StatusCode::TOO_MANY_REQUESTS, _) => {
            PushRelayOutcome::for_now("The push service is limiting messages.")
        }
        (_, Some(code)) if status.is_client_error() => {
            eprintln!(
                "labtether-hub: the push relay refused a push: {}",
                code.escape_debug()
            );
            PushRelayOutcome::refused(NOT_ACCEPTED)
        }
        _ if status.is_server_error() => {
            PushRelayOutcome::for_now(format!("{host} has an error of its own."))
        }
        _ => PushRelayOutcome::refused(&format!("{host} is not a LabTether push service.")),
    };
    PushRelayOutcome {
        status_code: Some(status.as_u16()),
        ..outcome
    }
}

pub(super) fn is_valid_relay_id(id: &str) -> bool {
    id.len() == 43
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn validate_relay_url(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim().trim_end_matches('/');
    let Some(rest) = trimmed.strip_prefix("https://") else {
        return Err("PUSH_RELAY_URL must use https://".to_owned());
    };
    if rest.is_empty() || rest.contains('@') || rest.contains('?') || rest.contains('#') {
        return Err("PUSH_RELAY_URL must not contain credentials, query, or fragment".to_owned());
    }
    Ok(trimmed.to_owned())
}
