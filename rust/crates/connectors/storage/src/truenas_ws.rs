//! Post-quantum WebSocket JSON-RPC 2.0 transport for modern TrueNAS (`/api/current`).
//!
//! TrueNAS 25.04+ introduced JSON-RPC 2.0 over WebSocket at `/api/current`, and
//! TrueNAS 25.10+ removed REST API v2.0. This transport reuses the caller's
//! `rustls::ClientConfig` (post-quantum `X25519MLKEM768` via `aws-lc-rs`, custom CA,
//! and strict-PQ rules) with zero external TLS stacks.

use std::fmt;
use std::io;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use rustls::ClientConfig;
use rustls_pki_types::ServerName;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use tokio_rustls::client::TlsStream;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
use tokio_tungstenite::tungstenite::{self, Message};
use url::Url;

use crate::{MAX_ERROR_MESSAGE_CHARS, MAX_RESPONSE_BYTES, StorageError};

const JSONRPC_METHOD_NOT_FOUND: i64 = -32601;
const JSONRPC_UNAUTHORIZED_CODE: i64 = -32001;
const MAX_SKIPPED_NOTIFICATIONS: usize = 256;

/// Outcome of opening and authenticating a TrueNAS `/api/current` WebSocket session.
pub(crate) enum WsOpenError {
    /// Server answered with a non-upgrade HTTP status (e.g. 404/405/501), indicating
    /// an older TrueNAS release without `/api/current` that should fall back to REST v2.0.
    EndpointUnavailable,
    /// Network, TLS, timeout, or authentication failure that must not be masked by fallback.
    Error(StorageError),
}

/// Error returned by a single JSON-RPC 2.0 method call.
pub(crate) enum RpcCallError {
    MethodNotFound(String),
    Other(StorageError),
}

impl From<RpcCallError> for StorageError {
    fn from(err: RpcCallError) -> Self {
        match err {
            RpcCallError::MethodNotFound(msg) => {
                Self::Transport(format!("TrueNAS JSON-RPC method not found: {msg}"))
            }
            RpcCallError::Other(inner) => inner,
        }
    }
}

/// Split a TrueNAS credential into optional `(username, api_key)` for `auth.login_ex`.
///
/// TrueNAS API keys follow `<id>-<secret>` and never contain `:`. Passing
/// `username:api_key` selects modern user-scoped `auth.login_ex` (`API_KEY_PLAIN`).
pub(crate) fn split_api_credential(raw: &str) -> (Option<&str>, &str) {
    if let Some((user, key)) = raw.split_once(':')
        && !user.is_empty()
        && !key.is_empty()
    {
        return (Some(user), key);
    }
    (None, raw)
}

#[derive(Clone)]
pub(crate) struct WsTransport {
    ws_url: Url,
    tls: Arc<ClientConfig>,
    timeout: Duration,
}

impl fmt::Debug for WsTransport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WsTransport")
            .field("ws_url", &self.ws_url.as_str())
            .field("timeout", &self.timeout)
            .finish()
    }
}

impl WsTransport {
    pub(crate) fn new(
        base_url: &Url,
        tls: Arc<ClientConfig>,
        timeout: Duration,
    ) -> Result<Self, StorageError> {
        let mut ws_url = base_url
            .join("api/current")
            .map_err(|err| StorageError::InvalidUrl(err.to_string()))?;
        let scheme = match ws_url.scheme() {
            "https" => "wss",
            "http" => "ws",
            other => {
                return Err(StorageError::InvalidUrl(format!(
                    "unsupported TrueNAS scheme: {other}"
                )));
            }
        };
        ws_url
            .set_scheme(scheme)
            .map_err(|()| StorageError::InvalidUrl("failed to build WebSocket URL".to_owned()))?;
        Ok(Self {
            ws_url,
            tls,
            timeout,
        })
    }

    pub(crate) fn set_timeout(&mut self, timeout: Duration) {
        if !timeout.is_zero() {
            self.timeout = timeout;
        }
    }

    /// Opens a WebSocket connection to `/api/current` and authenticates with `api_key`.
    pub(crate) async fn connect_and_auth(
        &self,
        api_key: &str,
    ) -> Result<JsonRpcSession, WsOpenError> {
        let socket = tokio::time::timeout(self.timeout, self.handshake())
            .await
            .map_err(|_| WsOpenError::Error(StorageError::Timeout))??;
        let mut session = JsonRpcSession {
            socket,
            next_id: 1,
            timeout: self.timeout,
        };
        if let Err(err) = session.authenticate(api_key).await {
            session.close().await;
            return Err(WsOpenError::Error(err));
        }
        Ok(session)
    }

    async fn handshake(&self) -> Result<WebSocketStream<WsStream>, WsOpenError> {
        let host = self
            .ws_url
            .host_str()
            .ok_or_else(|| WsOpenError::Error(StorageError::InvalidUrl("missing host".to_owned())))?
            .trim_matches(['[', ']'])
            .to_owned();
        let port = self.ws_url.port_or_known_default().ok_or_else(|| {
            WsOpenError::Error(StorageError::InvalidUrl("missing port".to_owned()))
        })?;
        let tcp = TcpStream::connect((host.as_str(), port))
            .await
            .map_err(|err| WsOpenError::Error(StorageError::Transport(err.to_string())))?;
        let _ = tcp.set_nodelay(true);

        let stream = if self.ws_url.scheme() == "wss" {
            let server_name = ServerName::try_from(host).map_err(|_| {
                WsOpenError::Error(StorageError::InvalidUrl(
                    "invalid TLS server name".to_owned(),
                ))
            })?;
            let tls = TlsConnector::from(Arc::clone(&self.tls))
                .connect(server_name, tcp)
                .await
                .map_err(|err| WsOpenError::Error(StorageError::Transport(err.to_string())))?;
            WsStream::Tls(Box::new(tls))
        } else {
            WsStream::Plain(tcp)
        };

        let config = WebSocketConfig::default()
            .max_message_size(Some(MAX_RESPONSE_BYTES))
            .max_frame_size(Some(MAX_RESPONSE_BYTES));
        match tokio_tungstenite::client_async_with_config(
            self.ws_url.as_str(),
            stream,
            Some(config),
        )
        .await
        {
            Ok((socket, _)) => Ok(socket),
            Err(tungstenite::Error::Http(resp)) => Err(classify_http_rejection(resp.status())),
            Err(err) => Err(WsOpenError::Error(StorageError::Transport(err.to_string()))),
        }
    }
}

fn classify_http_rejection(status: http::StatusCode) -> WsOpenError {
    let code = status.as_u16();
    if code == 401 || code == 403 {
        return WsOpenError::Error(StorageError::Unauthorized);
    }
    if matches!(
        code,
        200 | 301 | 302 | 307 | 308 | 400 | 404 | 405 | 426 | 501
    ) {
        return WsOpenError::EndpointUnavailable;
    }
    WsOpenError::Error(StorageError::HttpStatus {
        status: code,
        message: status
            .canonical_reason()
            .unwrap_or("WebSocket upgrade failed")
            .to_owned(),
    })
}

pub(crate) struct JsonRpcSession {
    socket: WebSocketStream<WsStream>,
    next_id: u64,
    timeout: Duration,
}

#[derive(Deserialize)]
struct LoginExResult {
    #[serde(default)]
    response_type: String,
}

#[derive(Deserialize)]
struct RpcEnvelope {
    #[serde(default)]
    id: Option<Value>,
    #[serde(default)]
    result: Option<Value>,
    #[serde(default)]
    error: Option<RpcErrorObj>,
}

#[derive(Deserialize)]
struct RpcErrorObj {
    code: i64,
    #[serde(default)]
    message: String,
    #[serde(default)]
    data: Option<Value>,
}

impl JsonRpcSession {
    async fn authenticate(&mut self, api_key: &str) -> Result<(), StorageError> {
        let (username, key) = split_api_credential(api_key);
        if let Some(user) = username {
            let params = json!([{
                "mechanism": "API_KEY_PLAIN",
                "username": user,
                "api_key": key,
            }]);
            match self.call::<LoginExResult>("auth.login_ex", params).await {
                Ok(res) if res.response_type.eq_ignore_ascii_case("SUCCESS") => return Ok(()),
                Ok(_) => return Err(StorageError::Unauthorized),
                Err(RpcCallError::MethodNotFound(_)) => {
                    // Older 25.04 preview without `auth.login_ex`: try key-only login.
                }
                Err(RpcCallError::Other(err)) => return Err(err),
            }
        }
        let ok: bool = match self.call("auth.login_with_api_key", json!([key])).await {
            Ok(ok) => ok,
            Err(RpcCallError::MethodNotFound(_)) => {
                return Err(StorageError::InvalidInput(
                    "TrueNAS requires a user-scoped API key (use username:api_key)".to_owned(),
                ));
            }
            Err(RpcCallError::Other(err)) => return Err(err),
        };
        if ok {
            Ok(())
        } else {
            Err(StorageError::Unauthorized)
        }
    }

    /// Sends one JSON-RPC 2.0 request and waits for the matching response `id`.
    pub(crate) async fn call<Resp: DeserializeOwned>(
        &mut self,
        method: &str,
        params: Value,
    ) -> Result<Resp, RpcCallError> {
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1).max(1);
        let payload = serde_json::to_string(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        }))
        .map_err(|err| RpcCallError::Other(StorageError::Decode(err)))?;

        tokio::time::timeout(self.timeout, self.exchange(id, payload))
            .await
            .map_err(|_| RpcCallError::Other(StorageError::Timeout))?
    }

    async fn exchange<Resp: DeserializeOwned>(
        &mut self,
        expected_id: u64,
        payload: String,
    ) -> Result<Resp, RpcCallError> {
        self.socket
            .send(Message::Text(payload.into()))
            .await
            .map_err(|err| RpcCallError::Other(StorageError::Transport(err.to_string())))?;

        let mut skipped = 0usize;
        loop {
            let next = self.socket.next().await.ok_or_else(|| {
                RpcCallError::Other(StorageError::Transport(
                    "TrueNAS WebSocket closed unexpectedly".to_owned(),
                ))
            })?;
            let msg =
                next.map_err(|err| RpcCallError::Other(StorageError::Transport(err.to_string())))?;
            match msg {
                Message::Text(text) => {
                    if text.len() > MAX_RESPONSE_BYTES {
                        return Err(RpcCallError::Other(StorageError::ResponseTooLarge));
                    }
                    let envelope: RpcEnvelope = serde_json::from_str(&text)
                        .map_err(|err| RpcCallError::Other(StorageError::Decode(err)))?;
                    if envelope.id.as_ref().and_then(Value::as_u64) != Some(expected_id) {
                        skipped += 1;
                        if skipped > MAX_SKIPPED_NOTIFICATIONS {
                            return Err(RpcCallError::Other(StorageError::Transport(
                                "TrueNAS sent too many unsolicited frames before answering"
                                    .to_owned(),
                            )));
                        }
                        continue;
                    }
                    if let Some(error) = envelope.error {
                        return Err(map_rpc_error(error));
                    }
                    let result = envelope.result.unwrap_or(Value::Null);
                    return serde_json::from_value(result)
                        .map_err(|err| RpcCallError::Other(StorageError::Decode(err)));
                }
                Message::Ping(data) => {
                    let _ = self.socket.send(Message::Pong(data)).await;
                }
                Message::Pong(_) => {}
                Message::Close(_) => {
                    return Err(RpcCallError::Other(StorageError::Transport(
                        "TrueNAS closed the WebSocket connection".to_owned(),
                    )));
                }
                Message::Binary(_) | Message::Frame(_) => {
                    skipped += 1;
                    if skipped > MAX_SKIPPED_NOTIFICATIONS {
                        return Err(RpcCallError::Other(StorageError::Transport(
                            "TrueNAS sent unexpected binary WebSocket frames".to_owned(),
                        )));
                    }
                }
            }
        }
    }

    pub(crate) async fn close(mut self) {
        let _ = tokio::time::timeout(Duration::from_secs(2), self.socket.close(None)).await;
    }
}

fn map_rpc_error(err: RpcErrorObj) -> RpcCallError {
    let msg = truncate_message(&err.message);
    if err.code == JSONRPC_METHOD_NOT_FOUND {
        return RpcCallError::MethodNotFound(msg);
    }
    let errname = err
        .data
        .as_ref()
        .and_then(|d| d.get("errname"))
        .and_then(Value::as_str);
    let errno = err
        .data
        .as_ref()
        .and_then(|d| d.get("error"))
        .and_then(Value::as_i64);
    let lower = msg.to_ascii_lowercase();
    if err.code == JSONRPC_UNAUTHORIZED_CODE
        || matches!(errname, Some("EACCES" | "EPERM" | "EAUTH"))
        || errno == Some(13)
        || lower.contains("not authenticated")
        || lower.contains("unauthorized")
    {
        return RpcCallError::Other(StorageError::Unauthorized);
    }
    RpcCallError::Other(StorageError::Transport(format!(
        "TrueNAS JSON-RPC error ({}): {msg}",
        err.code
    )))
}

fn truncate_message(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.chars().count() <= MAX_ERROR_MESSAGE_CHARS {
        return trimmed.to_owned();
    }
    let mut out: String = trimmed.chars().take(MAX_ERROR_MESSAGE_CHARS).collect();
    out.push_str("...");
    out
}

pub(crate) enum WsStream {
    Plain(TcpStream),
    Tls(Box<TlsStream<TcpStream>>),
}

impl AsyncRead for WsStream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Plain(stream) => Pin::new(stream).poll_read(cx, buf),
            Self::Tls(stream) => Pin::new(stream).poll_read(cx, buf),
        }
    }
}

impl AsyncWrite for WsStream {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        match self.get_mut() {
            Self::Plain(stream) => Pin::new(stream).poll_write(cx, buf),
            Self::Tls(stream) => Pin::new(stream).poll_write(cx, buf),
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Plain(stream) => Pin::new(stream).poll_flush(cx),
            Self::Tls(stream) => Pin::new(stream).poll_flush(cx),
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Plain(stream) => Pin::new(stream).poll_shutdown(cx),
            Self::Tls(stream) => Pin::new(stream).poll_shutdown(cx),
        }
    }
}
