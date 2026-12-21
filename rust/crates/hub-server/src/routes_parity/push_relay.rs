//! Post-quantum HTTPS forwarder (`PUSH_RELAY_URL`) to `services/push-relay`.

use std::fmt;
use std::time::Duration;

use http::header::CONTENT_TYPE;
use http::{Method, Request};
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use serde_json::{Value, json};
use tokio::time::timeout;

use crate::http_util::{PqHttpClient, build_pq_https_client};

const RELAY_TIMEOUT: Duration = Duration::from_secs(10);

/// Outcome of forwarding a notification to `services/push-relay`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PushRelayOutcome {
    pub delivered: bool,
    pub status_code: Option<u16>,
    pub unregistered: bool,
    pub error: Option<String>,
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
    /// Reads `PUSH_RELAY_URL` or `LABTETHER_PUSH_RELAY_URL` from the environment.
    /// Returns `None` when unset, empty, or set to `"off"`.
    pub fn from_env() -> Option<Self> {
        let raw = std::env::var("PUSH_RELAY_URL")
            .or_else(|_| std::env::var("LABTETHER_PUSH_RELAY_URL"))
            .ok()?;
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("off") {
            return None;
        }
        Self::new(trimmed, false, None).ok()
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
    pub async fn send_push(&self, registration_id: &str, payload: &Value) -> PushRelayOutcome {
        if !is_valid_relay_id(registration_id) {
            return PushRelayOutcome {
                delivered: false,
                status_code: None,
                unregistered: false,
                error: Some("invalid relay_registration_id".to_owned()),
            };
        }
        let endpoint = format!("{}/v1/push", self.base_url);
        let body = match serde_json::to_vec(&json!({
            "registration_id": registration_id,
            "payload": payload,
        })) {
            Ok(bytes) => bytes,
            Err(err) => {
                return PushRelayOutcome {
                    delivered: false,
                    status_code: None,
                    unregistered: false,
                    error: Some(err.to_string()),
                };
            }
        };
        let req = match Request::builder()
            .method(Method::POST)
            .uri(&endpoint)
            .header(CONTENT_TYPE, "application/json")
            .body(Full::new(Bytes::from(body)))
        {
            Ok(req) => req,
            Err(err) => {
                return PushRelayOutcome {
                    delivered: false,
                    status_code: None,
                    unregistered: false,
                    error: Some(err.to_string()),
                };
            }
        };
        let sent = timeout(RELAY_TIMEOUT, self.http.request(req)).await;
        let resp = match sent {
            Ok(Ok(resp)) => resp,
            Ok(Err(err)) => {
                return PushRelayOutcome {
                    delivered: false,
                    status_code: None,
                    unregistered: false,
                    error: Some(format!("push relay transport error: {err}")),
                };
            }
            Err(_) => {
                return PushRelayOutcome {
                    delivered: false,
                    status_code: None,
                    unregistered: false,
                    error: Some("push relay request timed out".to_owned()),
                };
            }
        };
        let status = resp.status();
        let _ = resp.into_body().collect().await;
        let code = status.as_u16();
        let unregistered = code == 404 || code == 410;
        PushRelayOutcome {
            delivered: status.is_success(),
            status_code: Some(code),
            unregistered,
            error: (!status.is_success()).then(|| format!("push relay returned HTTP {code}")),
        }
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
