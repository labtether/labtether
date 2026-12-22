//! Shared typed Hub HTTP client for LabTether desktop, CLI, and mobile clients.

pub mod admin;
pub mod agent_updates;
pub mod connections;
pub mod container_spec;
pub mod containers;
pub mod device_details;
mod diagnose;
pub mod docker_hosts;
pub mod endpoints;
pub mod enrollment;
pub mod files;
pub mod fleet_calls;
pub mod fleet_records;
pub mod hub_calls;
pub mod hub_records;
pub mod incidents;
pub mod notifications;
mod optional_time;
pub mod people;
pub mod raw_http;
pub mod record_edits;
pub mod recordings;
pub mod remote_view;
pub mod sso;
pub mod stacks;
pub mod terminal;
pub mod two_factor;
pub mod v3_mutations;

pub use diagnose::{TransportFailure, tls_error};
pub use raw_http::{RawHttpHeader, RawHttpResponse};

use http::header::{AUTHORIZATION, CONTENT_TYPE, ETAG, IF_NONE_MATCH};
use http::{Method, Request, StatusCode};
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper_rustls::{HttpsConnector, HttpsConnectorBuilder};
use hyper_util::client::legacy::Client;
use hyper_util::client::legacy::connect::HttpConnector;
use hyper_util::rt::TokioExecutor;
use labtether_pq_crypto::{
    native_root_cert_store, pq_client_config, pq_client_config_with_spki_pin,
};
use labtether_protocol::HeartbeatData;
pub use labtether_protocol::cron;
use rustls::RootCertStore;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use url::Url;

/// Maximum JSON response body read by the client (4 MiB).
const MAX_RESPONSE_BYTES: usize = 4 * 1024 * 1024;

#[derive(Debug, Error)]
pub enum ClientError {
    #[error("invalid hub url: {0}")]
    InvalidUrl(String),
    #[error("transport failure: {0}")]
    Transport(String),
    /// The token is not valid, or not any more. A `403` is an [`Self::HttpStatus`].
    #[error("authentication failed")]
    Unauthorized,
    #[error("hub returned status {status}: {message}")]
    HttpStatus { status: u16, message: String },
    #[error("response exceeded size limit")]
    ResponseTooLarge,
    #[error("invalid json payload: {0}")]
    Decode(#[from] serde_json::Error),
}

impl ClientError {
    /// The Hub's own reason, a sentence for a person. `None` when it gave none.
    pub fn hub_sentence(&self) -> Option<String> {
        // Older routes send a code in `error` and the sentence in `message`.
        self.hub_text("message").or_else(|| self.hub_text("error"))
    }

    /// The Hub's name for the reason, such as `group_changed`. Only some refusals have one.
    pub fn hub_code(&self) -> Option<String> {
        self.hub_text("code")
    }

    /// The field of the request that the Hub refused, such as `cron_expr`.
    pub fn hub_field(&self) -> Option<String> {
        self.hub_text("field")
    }

    fn hub_text(&self, key: &str) -> Option<String> {
        let Self::HttpStatus { message, .. } = self else {
            return None;
        };
        let body: serde_json::Value = serde_json::from_str(message).ok()?;
        let text = body.get(key)?.as_str()?.trim();
        (!text.is_empty()).then(|| text.to_owned())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HubHealth {
    pub status: String,
    pub version: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeSummary {
    pub asset_id: String,
    pub name: String,
    pub status: String,
    pub platform: String,
    pub capabilities: Vec<String>,
    /// When the device was last online. `0` when it never was; the Hub sends `null` then.
    #[serde(default, with = "optional_time")]
    pub last_seen_unix: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HeartbeatAck {
    pub asset_id: String,
    pub accepted: bool,
    pub status: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlertSummary {
    pub asset_id: String,
    pub asset_name: String,
    pub summary: String,
    pub active: bool,
    pub acknowledged: bool,
    pub updated_unix: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlertAckResponse {
    pub asset_id: String,
    pub acknowledged: bool,
}

#[derive(Debug, Clone)]
pub struct HubClient {
    base_url: Url,
    token: Option<String>,
    http: Client<HttpsConnector<HttpConnector>, Full<Bytes>>,
}

impl HubClient {
    /// Creates a Hub client backed by post-quantum TLS 1.3 (`X25519MLKEM768` preferred)
    /// using the host operating system's root certificates.
    pub fn new(base_url: &str, token: Option<String>) -> Result<Self, ClientError> {
        Self::new_with_strict_pq(base_url, token, false)
    }

    /// Creates a Hub client using the host operating system's root certificates and optional
    /// strict post-quantum mode (rejects servers that cannot negotiate `X25519MLKEM768`).
    pub fn new_with_strict_pq(
        base_url: &str,
        token: Option<String>,
        strict_pq: bool,
    ) -> Result<Self, ClientError> {
        let roots = native_root_cert_store().unwrap_or_else(|_| RootCertStore::empty());
        Self::with_root_certs(base_url, token, roots, strict_pq)
    }

    /// Creates a Hub client with explicit trust anchors and optional strict post-quantum mode
    /// (rejects servers that cannot negotiate `X25519MLKEM768`).
    pub fn with_root_certs(
        base_url: &str,
        token: Option<String>,
        roots: RootCertStore,
        strict_pq: bool,
    ) -> Result<Self, ClientError> {
        let tls_config = pq_client_config(roots, strict_pq)
            .map_err(|e| ClientError::Transport(e.to_string()))?;
        Self::from_tls_config(base_url, token, tls_config)
    }

    /// Creates a Hub client pinned to a single SPKI SHA-256 digest and optional strict
    /// post-quantum mode (rejects servers that cannot negotiate `X25519MLKEM768`).
    pub fn with_spki_pin(
        base_url: &str,
        token: Option<String>,
        spki_sha256: [u8; 32],
        strict_pq: bool,
    ) -> Result<Self, ClientError> {
        let tls_config = pq_client_config_with_spki_pin(spki_sha256, strict_pq)
            .map_err(|e| ClientError::Transport(e.to_string()))?;
        Self::from_tls_config(base_url, token, tls_config)
    }

    fn from_tls_config(
        base_url: &str,
        token: Option<String>,
        tls_config: rustls::ClientConfig,
    ) -> Result<Self, ClientError> {
        let trimmed = base_url.trim();
        if trimmed.starts_with("http:///") || trimmed.starts_with("https:///") {
            return Err(ClientError::InvalidUrl(
                "hub url is missing a host".to_owned(),
            ));
        }
        let parsed = Url::parse(trimmed).map_err(|e| ClientError::InvalidUrl(e.to_string()))?;
        if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
            return Err(ClientError::InvalidUrl(
                "hub url must use http or https with a host".to_owned(),
            ));
        }
        let connector = HttpsConnectorBuilder::new()
            .with_tls_config(tls_config)
            .https_or_http()
            .enable_http1()
            .build();
        let http = Client::builder(TokioExecutor::new()).build(connector);
        Ok(Self {
            base_url: parsed,
            token,
            http,
        })
    }

    pub fn base_url(&self) -> &Url {
        &self.base_url
    }

    pub async fn health(&self) -> Result<HubHealth, ClientError> {
        self.send_json(Method::GET, "healthz", Option::<&()>::None)
            .await
    }

    pub async fn list_nodes(&self) -> Result<Vec<NodeSummary>, ClientError> {
        self.send_json(Method::GET, "api/v2/nodes", Option::<&()>::None)
            .await
    }

    pub async fn list_alerts(&self) -> Result<Vec<AlertSummary>, ClientError> {
        self.send_json(Method::GET, "api/v2/alerts", Option::<&()>::None)
            .await
    }

    pub async fn ack_alert(&self, asset_id: &str) -> Result<AlertAckResponse, ClientError> {
        let trimmed = asset_id.trim();
        if trimmed.is_empty() || trimmed.contains('/') || trimmed.contains("..") {
            return Err(ClientError::InvalidUrl(
                "invalid asset id for alert acknowledgement".to_owned(),
            ));
        }
        self.send_json(
            Method::POST,
            &format!("api/v2/alerts/{trimmed}/ack"),
            Option::<&()>::None,
        )
        .await
    }

    pub async fn post_heartbeat(
        &self,
        agent_token: &str,
        heartbeat: &HeartbeatData,
    ) -> Result<HeartbeatAck, ClientError> {
        self.send_json_with_token(
            Method::POST,
            "api/v2/agents/heartbeat",
            Some(heartbeat),
            Some(agent_token),
        )
        .await
    }

    pub(crate) async fn send_json<Req: Serialize, Resp: for<'de> Deserialize<'de>>(
        &self,
        method: Method,
        path: &str,
        body: Option<&Req>,
    ) -> Result<Resp, ClientError> {
        self.send_json_with_token(method, path, body, self.token.as_deref())
            .await
    }

    async fn send_json_with_token<Req: Serialize, Resp: for<'de> Deserialize<'de>>(
        &self,
        method: Method,
        path: &str,
        body: Option<&Req>,
        token: Option<&str>,
    ) -> Result<Resp, ClientError> {
        let answer = self.exchange(method, path, body, token, None).await?;
        // A `204 No Content` answer has no body.
        let payload: &[u8] = if answer.body.is_empty() {
            b"null"
        } else {
            &answer.body
        };
        Ok(serde_json::from_slice(payload)?)
    }

    /// Reads a list only when it changed since the answer that carried `known`.
    ///
    /// Returns `None` when it did not. Otherwise returns the list and the tag to pass next time.
    pub async fn read_if_changed<Resp: for<'de> Deserialize<'de>>(
        &self,
        path: &str,
        known: Option<&str>,
    ) -> Result<Option<(Resp, Option<String>)>, ClientError> {
        let token = self.token.as_deref();
        let answer = self
            .exchange(Method::GET, path, None::<&()>, token, known)
            .await?;
        if answer.unchanged {
            return Ok(None);
        }
        Ok(Some((serde_json::from_slice(&answer.body)?, answer.tag)))
    }

    /// Reads an answer that is not JSON.
    pub(crate) async fn read_bytes(&self, path: &str) -> Result<Bytes, ClientError> {
        let token = self.token.as_deref();
        let answer = self
            .exchange(Method::GET, path, None::<&()>, token, None)
            .await?;
        Ok(answer.body)
    }

    async fn exchange<Req: Serialize>(
        &self,
        method: Method,
        path: &str,
        body: Option<&Req>,
        token: Option<&str>,
        known: Option<&str>,
    ) -> Result<Answer, ClientError> {
        let target = self
            .base_url
            .join(path)
            .map_err(|e| ClientError::InvalidUrl(e.to_string()))?;
        let payload = match body {
            Some(value) => Bytes::from(serde_json::to_vec(value)?),
            None => Bytes::new(),
        };
        let mut builder = Request::builder().method(method).uri(target.as_str());
        if !payload.is_empty() {
            builder = builder.header(CONTENT_TYPE, "application/json");
        }
        if let Some(bearer) = token {
            builder = builder.header(AUTHORIZATION, format!("Bearer {bearer}"));
        }
        if let Some(tag) = known {
            builder = builder.header(IF_NONE_MATCH, tag);
        }
        let req = builder
            .body(Full::new(payload))
            .map_err(|e| ClientError::Transport(e.to_string()))?;

        let resp = self
            .http
            .request(req)
            .await
            .map_err(|e| ClientError::Transport(e.to_string()))?;
        let status = resp.status();
        let tag = resp.headers().get(ETAG);
        let tag = tag.and_then(|tag| tag.to_str().ok()).map(str::to_owned);
        let collected = resp
            .into_body()
            .collect()
            .await
            .map_err(|e| ClientError::Transport(e.to_string()))?
            .to_bytes();
        if collected.len() > MAX_RESPONSE_BYTES {
            return Err(ClientError::ResponseTooLarge);
        }
        if status == StatusCode::UNAUTHORIZED {
            return Err(ClientError::Unauthorized);
        }
        let unchanged = known.is_some() && status == StatusCode::NOT_MODIFIED;
        if !unchanged && !status.is_success() {
            let message = String::from_utf8_lossy(&collected).trim().to_owned();
            return Err(ClientError::HttpStatus {
                status: status.as_u16(),
                message,
            });
        }
        Ok(Answer {
            body: collected,
            tag,
            unchanged,
        })
    }
}

/// What came back for one request.
struct Answer {
    body: Bytes,
    tag: Option<String>,
    unchanged: bool,
}

#[cfg(test)]
mod tests {
    use super::{ClientError, HubClient};

    /// Risk: a person sees a code such as "conflict", or raw JSON, instead of the reason.
    #[test]
    fn the_reason_of_a_refusal_is_the_sentence_and_not_the_code() {
        let refusal = |body: &str| {
            let message = body.to_owned();
            let status = 409;
            ClientError::HttpStatus { status, message }.hub_sentence()
        };
        assert_eq!(
            refusal(r#"{"error":"nas01 is not connected."}"#).as_deref(),
            Some("nas01 is not connected.")
        );
        assert_eq!(
            refusal(r#"{"error":"conflict","message":"This is the only admin."}"#).as_deref(),
            Some("This is the only admin.")
        );
        assert_eq!(refusal("<html>Bad gateway</html>"), None);
    }

    /// Risk: accepting non-HTTP schemes like `file://`, hostless URLs, or traversal alert IDs
    /// lets callers construct malformed or escaped endpoints instead of failing locally.
    #[tokio::test]
    async fn rejects_non_http_hostless_urls_and_invalid_ack_alert_ids() {
        assert!(matches!(
            HubClient::new("file:///etc/passwd", None),
            Err(ClientError::InvalidUrl(_))
        ));
        assert!(matches!(
            HubClient::new("http:///nodes", None),
            Err(ClientError::InvalidUrl(_))
        ));
        assert!(matches!(
            HubClient::new_with_strict_pq("file:///etc/passwd", None, true),
            Err(ClientError::InvalidUrl(_))
        ));
        let client = HubClient::new_with_strict_pq("https://hub.example.test", None, true)
            .expect("valid https url");
        assert!(matches!(
            client.ack_alert("").await,
            Err(ClientError::InvalidUrl(_))
        ));
        assert!(matches!(
            client.ack_alert("../escape").await,
            Err(ClientError::InvalidUrl(_))
        ));
    }
}
