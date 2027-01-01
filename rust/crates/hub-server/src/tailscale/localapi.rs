//! Pure-Rust HTTP/1.1 client for Tailscale's `tailscaled` LocalAPI over Unix domain socket
//! (or loopback HTTP for tests), with zero new external crates and zero `unsafe`.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::Duration;

use http::{Method, Request, StatusCode};
use http_body_util::{BodyExt, Full, Limited};
use hyper::body::Bytes;
use hyper_util::rt::TokioIo;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio::time::timeout;

use super::TailscaleError;

/// Default Linux/Docker Unix socket path for `tailscaled`.
pub const DEFAULT_TAILSCALE_SOCKET: &str = "/var/run/tailscale/tailscaled.sock";

const LOCALAPI_HOST: &str = "local-tailscaled.sock";
const IO_TIMEOUT: Duration = Duration::from_secs(10);
const CERT_TIMEOUT: Duration = Duration::from_secs(60);
const MAX_RESPONSE_BYTES: usize = 1024 * 1024;

#[derive(Debug, Clone)]
enum LocalEndpoint {
    Unix(PathBuf),
    LoopbackTcp(SocketAddr),
}

/// Pure-Rust client talking directly to `tailscaled`'s `/localapi/v0/` endpoints.
#[derive(Debug, Clone)]
pub struct LocalApiClient {
    endpoint: LocalEndpoint,
}

impl LocalApiClient {
    /// Creates a client for a Unix domain socket path or a loopback `http://127.0.0.1:<port>` URL.
    pub fn new(raw: &str) -> Result<Self, TailscaleError> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(TailscaleError::InvalidConfig(
                "Tailscale socket path cannot be empty.".to_owned(),
            ));
        }
        if let Some(rest) = trimmed
            .strip_prefix("http://")
            .or_else(|| trimmed.strip_prefix("tcp://"))
        {
            let host_port = rest.trim_end_matches('/');
            let addr: SocketAddr = host_port.parse().map_err(|_| {
                TailscaleError::InvalidConfig(format!(
                    "Invalid Tailscale LocalAPI address '{trimmed}'."
                ))
            })?;
            if !addr.ip().is_loopback() {
                return Err(TailscaleError::InvalidConfig(
                    "Tailscale LocalAPI TCP address must be loopback (127.0.0.1 or ::1)."
                        .to_owned(),
                ));
            }
            return Ok(Self {
                endpoint: LocalEndpoint::LoopbackTcp(addr),
            });
        }
        Ok(Self {
            endpoint: LocalEndpoint::Unix(PathBuf::from(trimmed)),
        })
    }

    /// Queries `GET /localapi/v0/status`.
    pub async fn status(&self) -> Result<LocalStatus, TailscaleError> {
        let bytes = self
            .send(Method::GET, "/localapi/v0/status", None, IO_TIMEOUT)
            .await?;
        serde_json::from_slice(&bytes).map_err(|err| TailscaleError::Decode(err.to_string()))
    }

    /// Queries `GET /localapi/v0/serve-config`, returning an empty config when none is set.
    pub async fn get_serve_config(&self) -> Result<ServeConfig, TailscaleError> {
        let bytes = self
            .send(Method::GET, "/localapi/v0/serve-config", None, IO_TIMEOUT)
            .await?;
        let trimmed = std::str::from_utf8(&bytes).unwrap_or("").trim();
        if trimmed.is_empty() || trimmed == "null" {
            return Ok(ServeConfig::default());
        }
        serde_json::from_slice(&bytes).map_err(|err| TailscaleError::Decode(err.to_string()))
    }

    /// Posts the full updated `ServeConfig` to `POST /localapi/v0/serve-config`.
    pub async fn set_serve_config(&self, cfg: &ServeConfig) -> Result<(), TailscaleError> {
        let body =
            serde_json::to_vec(cfg).map_err(|err| TailscaleError::Decode(err.to_string()))?;
        let _ = self
            .send(
                Method::POST,
                "/localapi/v0/serve-config",
                Some(body),
                IO_TIMEOUT,
            )
            .await?;
        Ok(())
    }

    /// Fetches the node's Let's Encrypt certificate chain and private key PEM for `domain`.
    pub async fn fetch_cert_pair(
        &self,
        domain: &str,
    ) -> Result<(Vec<u8>, Vec<u8>), TailscaleError> {
        let domain = validate_ts_domain(domain)?;
        let cert_path = format!("/localapi/v0/cert/{domain}?type=crt");
        let key_path = format!("/localapi/v0/cert/{domain}?type=key");
        let cert_pem = self
            .send(Method::GET, &cert_path, None, CERT_TIMEOUT)
            .await?;
        let key_pem = self
            .send(Method::GET, &key_path, None, CERT_TIMEOUT)
            .await?;
        Ok((cert_pem, key_pem))
    }

    async fn send(
        &self,
        method: Method,
        path: &str,
        body: Option<Vec<u8>>,
        limit: Duration,
    ) -> Result<Vec<u8>, TailscaleError> {
        timeout(limit, self.send_inner(method, path, body))
            .await
            .map_err(|_| {
                TailscaleError::Unavailable("Timed out waiting for tailscaled LocalAPI.".to_owned())
            })?
    }

    async fn send_inner(
        &self,
        method: Method,
        path: &str,
        body: Option<Vec<u8>>,
    ) -> Result<Vec<u8>, TailscaleError> {
        match &self.endpoint {
            LocalEndpoint::LoopbackTcp(addr) => {
                let stream = TcpStream::connect(*addr).await.map_err(|err| {
                    TailscaleError::Unavailable(format!(
                        "Could not connect to Tailscale LocalAPI at {addr}: {err}"
                    ))
                })?;
                exchange_http1(stream, method, path, body).await
            }
            LocalEndpoint::Unix(sock_path) => {
                #[cfg(unix)]
                {
                    let stream = tokio::net::UnixStream::connect(sock_path)
                        .await
                        .map_err(|err| no_socket(sock_path, &err))?;
                    exchange_http1(stream, method, path, body).await
                }
                #[cfg(not(unix))]
                {
                    let _ = sock_path;
                    Err(TailscaleError::Unavailable(
                        "Tailscale Unix domain sockets are only supported on Linux and macOS."
                            .to_owned(),
                    ))
                }
            }
        }
    }
}

/// Why the socket does not answer. That there is none is the normal case of a Hub without Tailscale,
/// so that case gets a plain sentence.
#[cfg(unix)]
fn no_socket(path: &std::path::Path, error: &std::io::Error) -> TailscaleError {
    let path = path.display();
    TailscaleError::Unavailable(if error.kind() == std::io::ErrorKind::NotFound {
        format!("This Hub has no Tailscale. To use it, give the Hub Tailscale's socket, {path}.")
    } else {
        format!("The Hub cannot open Tailscale's socket, {path}: {error}.")
    })
}

async fn exchange_http1<S>(
    stream: S,
    method: Method,
    path: &str,
    body: Option<Vec<u8>>,
) -> Result<Vec<u8>, TailscaleError>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let (mut sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
        .await
        .map_err(|err| TailscaleError::Unavailable(format!("LocalAPI handshake failed: {err}")))?;
    tokio::spawn(async move {
        let _ = conn.await;
    });

    let mut builder = Request::builder()
        .method(method)
        .uri(path)
        .header("host", LOCALAPI_HOST)
        .header("sec-tailscale", "localapi")
        .header("user-agent", "labtether-hub");
    let payload = if let Some(bytes) = body {
        builder = builder.header("content-type", "application/json");
        Full::new(Bytes::from(bytes))
    } else {
        Full::new(Bytes::new())
    };
    let req = builder
        .body(payload)
        .map_err(|err| TailscaleError::InvalidConfig(err.to_string()))?;

    let resp = sender
        .send_request(req)
        .await
        .map_err(|err| TailscaleError::Unavailable(format!("LocalAPI request failed: {err}")))?;
    let status = resp.status();
    let collected = Limited::new(resp.into_body(), MAX_RESPONSE_BYTES)
        .collect()
        .await
        .map_err(|err| TailscaleError::Decode(format!("LocalAPI response body error: {err}")))?
        .to_bytes();

    if !status.is_success() {
        let detail = String::from_utf8_lossy(&collected).trim().to_owned();
        let detail = if detail.is_empty() {
            status
                .canonical_reason()
                .unwrap_or("request rejected")
                .to_owned()
        } else {
            detail
        };
        return Err(TailscaleError::Api {
            status: status.as_u16(),
            detail,
        });
    }
    let _ = StatusCode::OK;
    Ok(collected.to_vec())
}

/// Subset of `ipnstate.Status` returned by `GET /localapi/v0/status`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct LocalStatus {
    #[serde(default)]
    pub backend_state: String,
    #[serde(default)]
    pub cert_domains: Vec<String>,
    #[serde(default, rename = "Self")]
    pub self_node: Option<LocalPeerStatus>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct LocalPeerStatus {
    #[serde(default, rename = "DNSName")]
    pub dns_name: String,
    #[serde(default, rename = "TailscaleIPs")]
    pub tailscale_ips: Vec<String>,
    #[serde(default)]
    pub capabilities: Vec<String>,
    #[serde(default)]
    pub cap_map: BTreeMap<String, Value>,
}

impl LocalStatus {
    pub fn dns_name(&self) -> Option<String> {
        self.self_node
            .as_ref()
            .map(|n| n.dns_name.trim().trim_end_matches('.').to_owned())
            .filter(|name| !name.is_empty())
    }

    pub fn tailscale_ips(&self) -> Vec<String> {
        self.self_node
            .as_ref()
            .map(|n| n.tailscale_ips.clone())
            .unwrap_or_default()
    }

    pub fn has_https(&self) -> bool {
        !self.cert_domains.is_empty() || self.has_cap("https")
    }

    pub fn has_funnel(&self) -> bool {
        self.has_cap("funnel") || self.has_cap("funnel-ports")
    }

    fn has_cap(&self, needle: &str) -> bool {
        let Some(node) = &self.self_node else {
            return false;
        };
        let matches = |cap: &str| {
            let lower = cap.to_ascii_lowercase();
            lower == needle
                || lower.ends_with(&format!("/{needle}"))
                || lower.ends_with(&format!(":{needle}"))
        };
        node.capabilities.iter().any(|c| matches(c)) || node.cap_map.keys().any(|k| matches(k))
    }
}

/// Tailscale `ipn.ServeConfig` preserving unknown fields and sibling services.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct ServeConfig {
    #[serde(default, rename = "TCP", skip_serializing_if = "BTreeMap::is_empty")]
    pub tcp: BTreeMap<String, TcpPortHandler>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub web: BTreeMap<String, WebServerConfig>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub allow_funnel: BTreeMap<String, bool>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct TcpPortHandler {
    #[serde(default, rename = "HTTPS", skip_serializing_if = "is_false")]
    pub https: bool,
    #[serde(
        default,
        rename = "TCPForward",
        skip_serializing_if = "String::is_empty"
    )]
    pub tcp_forward: String,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct WebServerConfig {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub handlers: BTreeMap<String, HttpHandler>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct HttpHandler {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub proxy: String,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

const fn is_false(v: &bool) -> bool {
    !*v
}

pub(crate) fn validate_ts_domain(domain: &str) -> Result<String, TailscaleError> {
    let trimmed = domain.trim().trim_end_matches('.').to_ascii_lowercase();
    if trimmed.is_empty()
        || trimmed.len() > 253
        || !trimmed.ends_with(".ts.net")
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.')
    {
        return Err(TailscaleError::InvalidConfig(format!(
            "Invalid Tailscale MagicDNS hostname '{domain}'."
        )));
    }
    Ok(trimmed)
}
