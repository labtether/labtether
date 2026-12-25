//! Post-quantum signed webhook delivery with SSRF validation and bounded draining.

use std::fmt;
use std::net::IpAddr;
use std::time::Duration;

use http::header::{CONTENT_TYPE, HeaderName, HeaderValue};
use http::{Method, Request, Uri};
use http_body_util::{BodyExt, Full};
use hyper::body::{Bytes, Incoming};
use labtether_hub_core::automation::{
    WebhookPolicy, WebhookSigner, validate_resolved_ip, validate_webhook_url,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::time::timeout;

use super::{SchedulerConfig, SchedulerError};
use crate::http_util::{PqHttpClient, build_pq_https_client};

/// Replay-resistant HMAC-SHA256 signature header (`t=<unix>,v1=<hex>`).
pub const SIGNATURE_HEADER: &str = "x-labtether-signature";

/// What a person reads for an address that the outbound rules do not allow.
pub(crate) const REFUSED_ADDRESS: &str = "LabTether does not send to this address.";

const MAX_RESPONSE_DRAIN_BYTES: usize = 64 * 1024;

type PreparedRequest = (Uri, Option<String>, Request<Full<Bytes>>);

/// Result of a single outbound webhook delivery attempt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeliveryOutcome {
    pub delivered: bool,
    pub status_code: Option<u16>,
    pub signature: Option<String>,
    pub error: Option<String>,
}

impl DeliveryOutcome {
    /// The Hub had a reason not to send it.
    pub(crate) fn not_sent(reason: &str) -> Self {
        Self::failed(None, None, reason)
    }

    fn failed(status_code: Option<u16>, signature: Option<String>, msg: impl Into<String>) -> Self {
        Self {
            delivered: false,
            status_code,
            signature,
            error: Some(msg.into()),
        }
    }
}

/// Payload format stored in a queued `JobKind::WebhookDelivery` job.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WebhookJobPayload {
    pub url: String,
    pub secret: String,
    pub body: Value,
}

impl fmt::Debug for WebhookJobPayload {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WebhookJobPayload")
            .field("url", &"[REDACTED]")
            .field("secret", &"[REDACTED]")
            .field("body", &self.body)
            .finish()
    }
}

/// Outbound webhook sender using `hyper-rustls` and `labtether-pq-crypto`.
#[derive(Clone)]
pub struct WebhookDispatcher {
    policy: WebhookPolicy,
    timeout: Duration,
    strict_pq: bool,
    http: PqHttpClient,
}

impl fmt::Debug for WebhookDispatcher {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WebhookDispatcher")
            .field("policy", &self.policy)
            .field("timeout", &self.timeout)
            .field("strict_pq", &self.strict_pq)
            .finish()
    }
}

impl WebhookDispatcher {
    /// Creates a webhook dispatcher backed by post-quantum TLS 1.3.
    pub fn new(
        policy: WebhookPolicy,
        webhook_timeout: Duration,
        strict_pq: bool,
        ca_pem: Option<&str>,
    ) -> Result<Self, SchedulerError> {
        if webhook_timeout.is_zero() {
            return Err(SchedulerError::InvalidConfig(
                "webhook_timeout must be greater than zero".to_owned(),
            ));
        }
        let http = build_pq_https_client(strict_pq, policy.allow_insecure_http, ca_pem)
            .map_err(SchedulerError::Tls)?;
        Ok(Self {
            policy,
            timeout: webhook_timeout,
            strict_pq,
            http,
        })
    }

    /// Builds a dispatcher from [`SchedulerConfig`].
    pub fn from_config(config: &SchedulerConfig) -> Result<Self, SchedulerError> {
        Self::new(
            config.webhook_policy,
            config.webhook_timeout,
            config.strict_pq,
            config.ca_pem.as_deref(),
        )
    }

    pub fn policy(&self) -> WebhookPolicy {
        self.policy
    }

    /// Signs and POSTs JSON bytes after SSRF and scheme validation.
    ///
    /// Hostnames are resolved and every returned IP is checked before dispatch.
    /// `hyper-rustls`'s default connector resolves hostnames again when opening
    /// the socket.
    pub async fn deliver(
        &self,
        url: &str,
        signing_secret: &str,
        payload: &[u8],
        timestamp_unix: i64,
    ) -> DeliveryOutcome {
        let (uri, signature, req) =
            match prepare_request(self.policy, url, signing_secret, payload, timestamp_unix) {
                Ok(parts) => parts,
                Err(msg) => return DeliveryOutcome::failed(None, None, msg),
            };

        let sent = timeout(self.timeout, async {
            if let Err(msg) = validate_resolved_target(&uri, self.policy.allow_private).await {
                return DeliveryOutcome::failed(None, None, msg);
            }
            let resp = match self.http.request(req).await {
                Ok(resp) => resp,
                Err(_) => return DeliveryOutcome::failed(None, signature, no_answer(&uri)),
            };
            let status = resp.status();
            let _ = drain_response_bounded(resp.into_body()).await;
            if status.is_success() {
                DeliveryOutcome {
                    delivered: true,
                    status_code: Some(status.as_u16()),
                    signature,
                    error: None,
                }
            } else {
                DeliveryOutcome::failed(
                    Some(status.as_u16()),
                    signature,
                    format!("The server answered {}.", status.as_u16()),
                )
            }
        })
        .await;

        sent.unwrap_or_else(|_| DeliveryOutcome::failed(None, None, no_answer(&uri)))
    }

    /// Serializes `payload` to JSON and dispatches it via [`Self::deliver`].
    pub async fn deliver_json(
        &self,
        url: &str,
        signing_secret: &str,
        payload: &Value,
        timestamp_unix: i64,
    ) -> DeliveryOutcome {
        let bytes = match serde_json::to_vec(payload) {
            Ok(bytes) => bytes,
            Err(err) => {
                return DeliveryOutcome::failed(
                    None,
                    None,
                    format!("failed to encode webhook payload: {err}"),
                );
            }
        };
        self.deliver(url, signing_secret, &bytes, timestamp_unix)
            .await
    }
}

fn no_answer(uri: &Uri) -> String {
    format!("No answer from {}.", uri.host().unwrap_or("the server"))
}

/// An empty secret means that the webhook is sent without a signature.
fn prepare_request(
    policy: WebhookPolicy,
    url: &str,
    signing_secret: &str,
    payload: &[u8],
    timestamp_unix: i64,
) -> Result<PreparedRequest, String> {
    let normalized = validate_webhook_url(url, policy).map_err(|_| REFUSED_ADDRESS.to_owned())?;
    let uri: Uri = normalized
        .parse()
        .map_err(|_| "invalid webhook uri".to_owned())?;
    let mut req = Request::builder()
        .method(Method::POST)
        .uri(uri.clone())
        .header(CONTENT_TYPE, "application/json");
    let signature = if signing_secret.is_empty() {
        None
    } else {
        let signer = WebhookSigner::new(signing_secret).map_err(|err| err.to_string())?;
        let signature = signer.sign_timestamped(timestamp_unix, payload);
        let value = HeaderValue::from_str(&signature)
            .map_err(|_| "generated signature header was invalid".to_owned())?;
        req = req.header(HeaderName::from_static(SIGNATURE_HEADER), value);
        Some(signature)
    };
    let req = req
        .body(Full::new(Bytes::copy_from_slice(payload)))
        .map_err(|err| err.to_string())?;
    Ok((uri, signature, req))
}

async fn validate_resolved_target(uri: &Uri, allow_private: bool) -> Result<(), String> {
    let host = uri
        .host()
        .ok_or_else(|| "webhook url is missing a host".to_owned())?;
    let clean = host
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(host);
    let encrypted = uri.scheme_str() == Some("https");
    if let Ok(ip) = clean.parse::<IpAddr>() {
        return validate_ip(ip, allow_private, encrypted);
    }
    let port = uri.port_u16().unwrap_or(match uri.scheme_str() {
        Some("https") => 443,
        _ => 80,
    });
    let addrs: Vec<_> = tokio::net::lookup_host((clean, port))
        .await
        .map_err(|_| format!("The address {clean} was not found."))?
        .collect();
    if addrs.is_empty() {
        return Err(format!("The address {clean} was not found."));
    }
    for addr in addrs {
        validate_ip(addr.ip(), allow_private, encrypted)?;
    }
    Ok(())
}

/// Without encryption, a webhook may only go to the person's own network.
fn validate_ip(ip: IpAddr, allow_private: bool, encrypted: bool) -> Result<(), String> {
    validate_resolved_ip(ip, allow_private).map_err(|_| REFUSED_ADDRESS.to_owned())?;
    if !encrypted && validate_resolved_ip(ip, false).is_ok() {
        return Err("Use https for an address outside your network.".to_owned());
    }
    Ok(())
}

async fn drain_response_bounded(mut body: Incoming) -> Result<(), String> {
    let mut drained = 0usize;
    while let Some(frame_res) = body.frame().await {
        let frame = frame_res.map_err(|err| format!("response read error: {err}"))?;
        if let Ok(chunk) = frame.into_data() {
            drained = drained.saturating_add(chunk.len());
            if drained >= MAX_RESPONSE_DRAIN_BYTES {
                break;
            }
        }
    }
    Ok(())
}
