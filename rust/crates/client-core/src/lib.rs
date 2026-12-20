//! Shared typed Hub HTTP client for LabTether desktop, CLI, and mobile clients.

use http::header::{AUTHORIZATION, CONTENT_TYPE};
use http::{Method, Request, StatusCode};
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper_util::client::legacy::Client;
use hyper_util::client::legacy::connect::HttpConnector;
use hyper_util::rt::TokioExecutor;
use labtether_protocol::HeartbeatData;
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
    #[error("authentication failed")]
    Unauthorized,
    #[error("hub returned status {status}: {message}")]
    HttpStatus { status: u16, message: String },
    #[error("response exceeded size limit")]
    ResponseTooLarge,
    #[error("invalid json payload: {0}")]
    Decode(#[from] serde_json::Error),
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
    pub last_seen_unix: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HeartbeatAck {
    pub asset_id: String,
    pub accepted: bool,
    pub status: String,
}

#[derive(Debug, Clone)]
pub struct HubClient {
    base_url: Url,
    token: Option<String>,
    http: Client<HttpConnector, Full<Bytes>>,
}

impl HubClient {
    pub fn new(base_url: &str, token: Option<String>) -> Result<Self, ClientError> {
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
        let connector = HttpConnector::new();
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

    async fn send_json<Req: Serialize, Resp: for<'de> Deserialize<'de>>(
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
        let req = builder
            .body(Full::new(payload))
            .map_err(|e| ClientError::Transport(e.to_string()))?;

        let resp = self
            .http
            .request(req)
            .await
            .map_err(|e| ClientError::Transport(e.to_string()))?;
        let status = resp.status();
        let collected = resp
            .into_body()
            .collect()
            .await
            .map_err(|e| ClientError::Transport(e.to_string()))?
            .to_bytes();
        if collected.len() > MAX_RESPONSE_BYTES {
            return Err(ClientError::ResponseTooLarge);
        }
        if status == StatusCode::UNAUTHORIZED || status == StatusCode::FORBIDDEN {
            return Err(ClientError::Unauthorized);
        }
        if !status.is_success() {
            let message = String::from_utf8_lossy(&collected).trim().to_owned();
            return Err(ClientError::HttpStatus {
                status: status.as_u16(),
                message,
            });
        }
        Ok(serde_json::from_slice(&collected)?)
    }
}

#[cfg(test)]
mod tests {
    use super::{ClientError, HubClient};

    /// Risk: accepting non-HTTP schemes like `file://` or hostless URLs lets callers
    /// construct malformed client endpoints instead of failing at configuration time.
    #[test]
    fn rejects_non_http_and_hostless_urls() {
        assert!(matches!(
            HubClient::new("file:///etc/passwd", None),
            Err(ClientError::InvalidUrl(_))
        ));
        assert!(matches!(
            HubClient::new("http:///nodes", None),
            Err(ClientError::InvalidUrl(_))
        ));
    }
}
