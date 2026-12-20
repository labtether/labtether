//! Post-quantum signed webhook delivery with SSRF validation and bounded draining.

use std::fmt;
use std::net::IpAddr;
use std::time::Duration;

use http::header::{CONTENT_TYPE, HeaderName, HeaderValue};
use http::{Method, Request, Uri};
use http_body_util::{BodyExt, Full};
use hyper::body::{Bytes, Incoming};
use hyper_rustls::{HttpsConnector, HttpsConnectorBuilder};
use hyper_util::client::legacy::Client;
use hyper_util::client::legacy::connect::HttpConnector;
use hyper_util::rt::TokioExecutor;
use labtether_hub_core::automation::{
    WebhookPolicy, WebhookSigner, validate_resolved_ip, validate_webhook_url,
};
use labtether_pq_crypto::{native_root_cert_store, pq_client_config, root_cert_store_from_pem};
use rustls::RootCertStore;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::time::timeout;

use super::{SchedulerConfig, SchedulerError};

/// Replay-resistant HMAC-SHA256 signature header (`t=<unix>,v1=<hex>`).
pub const SIGNATURE_HEADER: &str = "x-labtether-signature";

const MAX_RESPONSE_DRAIN_BYTES: usize = 64 * 1024;

type HttpClient = Client<HttpsConnector<HttpConnector>, Full<Bytes>>;
type PreparedRequest = (Uri, String, Request<Full<Bytes>>);

/// Result of a single outbound webhook delivery attempt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeliveryOutcome {
    pub delivered: bool,
    pub status_code: Option<u16>,
    pub signature: Option<String>,
    pub error: Option<String>,
}

impl DeliveryOutcome {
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
            .field("url", &self.url)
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
    http: HttpClient,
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
        let custom_pem = ca_pem.map(str::trim).filter(|pem| !pem.is_empty());
        let roots = match custom_pem {
            Some(pem) => root_cert_store_from_pem(pem.as_bytes())
                .map_err(|err| SchedulerError::Tls(err.to_string()))?,
            None => match native_root_cert_store() {
                Ok(store) => store,
                Err(err) if !policy.allow_insecure_http => {
                    return Err(SchedulerError::Tls(err.to_string()));
                }
                Err(_) => RootCertStore::empty(),
            },
        };
        let tls_config = pq_client_config(roots, strict_pq)
            .map_err(|err| SchedulerError::Tls(err.to_string()))?;
        let builder = HttpsConnectorBuilder::new().with_tls_config(tls_config);
        let connector = if policy.allow_insecure_http {
            builder.https_or_http().enable_http1().build()
        } else {
            builder.https_only().enable_http1().build()
        };
        Ok(Self {
            policy,
            timeout: webhook_timeout,
            strict_pq,
            http: Client::builder(TokioExecutor::new()).build(connector),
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
                Err(err) => {
                    return DeliveryOutcome::failed(
                        None,
                        Some(signature),
                        format!("transport error: {err}"),
                    );
                }
            };
            let status = resp.status();
            let _ = drain_response_bounded(resp.into_body()).await;
            if status.is_success() {
                DeliveryOutcome {
                    delivered: true,
                    status_code: Some(status.as_u16()),
                    signature: Some(signature),
                    error: None,
                }
            } else {
                DeliveryOutcome::failed(
                    Some(status.as_u16()),
                    Some(signature),
                    format!("webhook returned HTTP status {}", status.as_u16()),
                )
            }
        })
        .await;

        sent.unwrap_or_else(|_| DeliveryOutcome::failed(None, None, "webhook delivery timed out"))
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

fn prepare_request(
    policy: WebhookPolicy,
    url: &str,
    signing_secret: &str,
    payload: &[u8],
    timestamp_unix: i64,
) -> Result<PreparedRequest, String> {
    let normalized = validate_webhook_url(url, policy).map_err(|err| err.to_string())?;
    let signer = WebhookSigner::new(signing_secret).map_err(|err| err.to_string())?;
    let uri: Uri = normalized
        .parse()
        .map_err(|_| "invalid webhook uri".to_owned())?;
    let signature = signer.sign_timestamped(timestamp_unix, payload);
    let sig_value = HeaderValue::from_str(&signature)
        .map_err(|_| "generated signature header was invalid".to_owned())?;
    let req = Request::builder()
        .method(Method::POST)
        .uri(uri.clone())
        .header(CONTENT_TYPE, "application/json")
        .header(HeaderName::from_static(SIGNATURE_HEADER), sig_value)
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
    if let Ok(ip) = clean.parse::<IpAddr>() {
        return validate_resolved_ip(ip, allow_private).map_err(|err| err.to_string());
    }
    let port = uri.port_u16().unwrap_or(match uri.scheme_str() {
        Some("https") => 443,
        _ => 80,
    });
    let addrs: Vec<_> = tokio::net::lookup_host((clean, port))
        .await
        .map_err(|err| format!("dns lookup failed: {err}"))?
        .collect();
    if addrs.is_empty() {
        return Err("webhook host did not resolve".to_owned());
    }
    for addr in addrs {
        validate_resolved_ip(addr.ip(), allow_private).map_err(|err| err.to_string())?;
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
