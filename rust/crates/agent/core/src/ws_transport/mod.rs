//! Post-quantum WebSocket transport between the Rust agent and the Hub broker.
//!
//! Opens TCP to `ws://` or `wss://`, wraps `wss://` in TLS 1.3 via
//! `labtether_pq_crypto::pq_client_config`, sends `Authorization: Bearer <token>`,
//! and exchanges JSON [`AgentWsFrame`] messages matching `BrokerFrame`.

use std::sync::Arc;
use std::time::Duration;
use std::{fmt, io};

use futures_util::{SinkExt, StreamExt};
use http::{HeaderValue, Uri};
use labtether_pq_crypto::{
    PqError, is_post_quantum_kx, native_root_cert_store, pq_client_config, root_cert_store_from_pem,
};
use labtether_protocol::{
    CommandRequestData, DeviceLogBatch, FileAnswer, FileRequest, HeartbeatData, StackReply,
    StackRequest,
};
use rustls::NamedGroup;
use rustls::pki_types::ServerName;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
use tokio_tungstenite::tungstenite::{self, Message as WsMessage};

use crate::net::{Endpoint, HubStream};
use crate::v3_loop::Secret;

pub mod download;
mod remote_view;

pub use remote_view::open_remote_view_socket;

/// Maximum serialized byte size for one JSON WebSocket frame.
pub const MAX_WS_FRAME_BYTES: usize = 512 * 1024;

/// Errors returned while configuring, opening, or driving an agent WebSocket session.
#[derive(Debug, thiserror::Error)]
pub enum WsTransportError {
    #[error("invalid WebSocket URL: {0}")]
    InvalidUrl(String),
    #[error("unsupported WebSocket scheme {0:?}; expected ws or wss")]
    InvalidScheme(String),
    #[error("invalid WebSocket transport config: {0}")]
    InvalidConfig(&'static str),
    #[error("TCP connection failed: {0}")]
    Connect(io::Error),
    #[error("TLS handshake failed: {0}")]
    Tls(String),
    #[error("post-quantum TLS setup failed: {0}")]
    Pq(#[from] PqError),
    #[error("strict post-quantum mode rejected key exchange group {0:?}")]
    DowngradeRejected(Option<NamedGroup>),
    #[error("Hub rejected WebSocket upgrade with HTTP {0}")]
    HttpStatus(u16),
    #[error("WebSocket error: {0}")]
    WebSocket(String),
    #[error("protocol error: {0}")]
    Protocol(String),
    #[error("Hub returned error: {message}")]
    ServerError {
        code: Option<String>,
        message: String,
    },
    #[error("WebSocket frame exceeds maximum size")]
    PayloadTooLarge,
    #[error("WebSocket closed before registration completed")]
    Closed,
    #[error("connection and registration timed out")]
    Timeout,
}

impl WsTransportError {
    /// The failure in words for the person setting up the device. `hub` is
    /// the host and port in the Hub's address.
    pub fn plain(&self, hub: &str) -> String {
        match self {
            Self::Connect(_) | Self::Timeout | Self::Closed => format!("No answer from {hub}."),
            Self::Tls(detail) if detail.contains("not valid for name") => format!(
                "The Hub's certificate does not name {hub}. Set LABTETHER_EXTERNAL_URL on the Hub to this address."
            ),
            Self::Tls(detail) if detail.contains("invalid peer certificate") => {
                "The Hub's certificate is not trusted.".to_owned()
            }
            Self::HttpStatus(401 | 403) => "The Hub rejected this device's token.".to_owned(),
            Self::HttpStatus(404) => format!("{hub} is not a LabTether Hub."),
            Self::ServerError { message, .. } => message.clone(),
            other => format!("{hub}: {other}"),
        }
    }
}

impl WsTransportError {
    /// The Hub does not let this device in with this secret. Trying again
    /// soon does not help.
    pub fn is_refusal(&self) -> bool {
        match self {
            Self::HttpStatus(401 | 403) => true,
            Self::ServerError { code, .. } => {
                code.as_deref().is_some_and(|code| code != "not_saved")
            }
            _ => false,
        }
    }

    /// The Hub has this device already, with other access.
    pub fn is_known_device(&self) -> bool {
        matches!(self, Self::ServerError { code: Some(code), .. } if code == "device_exists")
    }
}

/// Configuration for connecting and registering an agent WebSocket session.
#[derive(Clone)]
pub struct WsTransportConfig {
    pub url: String,
    pub agent_token: String,
    pub asset_id: String,
    pub hostname: String,
    pub platform: String,
    /// What this device can do, sent when it registers so the Hub offers
    /// only those actions.
    pub capabilities: Vec<String>,
    pub ca_pem: Option<String>,
    pub strict_pq: bool,
    pub connect_timeout: Duration,
}

impl fmt::Debug for WsTransportConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WsTransportConfig")
            .field("url", &self.url)
            .field("agent_token", &"[redacted]")
            .field("asset_id", &self.asset_id)
            .field("hostname", &self.hostname)
            .field("platform", &self.platform)
            .field("capabilities", &self.capabilities)
            .field("ca_pem", &self.ca_pem.as_ref().map(|_| "[pem]"))
            .field("strict_pq", &self.strict_pq)
            .field("connect_timeout", &self.connect_timeout)
            .finish()
    }
}

/// Command reply payload matching the Hub broker's `CommandReply`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentCommandReply {
    pub status: String,
    pub output: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i64>,
}

/// JSON wire envelope matching `hub-server`'s `BrokerFrame`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AgentWsFrame {
    Register {
        asset_id: String,
        #[serde(default)]
        platform: String,
        #[serde(default)]
        capabilities: Vec<String>,
    },
    Registered {
        asset_id: String,
        session_id: u64,
        /// What this Hub takes beyond the first v3 protocol, such as
        /// [`LOGS_FEATURE`](labtether_protocol::LOGS_FEATURE).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        features: Vec<String>,
    },
    /// The credential that replaces an enrollment token, sent once.
    DeviceCredential {
        asset_id: String,
        credential: Secret,
    },
    Heartbeat {
        data: HeartbeatData,
    },
    Command {
        request_id: String,
        command: CommandRequestData,
    },
    Reply {
        request_id: String,
        reply: AgentCommandReply,
    },
    /// Opens a shell or local serial console. Sent only to a device that offers a terminal.
    TerminalStart {
        session_id: String,
        cols: i64,
        rows: i64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        serial_device: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        baud_rate: Option<u32>,
    },
    TerminalStarted {
        session_id: String,
    },
    TerminalChunk {
        session_id: String,
        data: String,
    },
    /// The person has received this many more bytes of output.
    TerminalAck {
        session_id: String,
        bytes: u64,
    },
    TerminalResize {
        session_id: String,
        cols: i64,
        rows: i64,
    },
    /// Sends a serial line BREAK to an active hardware serial session.
    TerminalBreak {
        session_id: String,
    },
    TerminalClose {
        session_id: String,
        #[serde(default)]
        reason: String,
    },
    FileRequest {
        request_id: String,
        request: FileRequest,
    },
    FileReply {
        request_id: String,
        answer: FileAnswer,
        /// More answers to the same request follow.
        #[serde(default)]
        more: bool,
    },
    StackRequest {
        request_id: String,
        request: StackRequest,
    },
    StackReply {
        request_id: String,
        reply: StackReply,
    },
    /// New lines of the device's system log. Nothing answers them.
    LogBatch {
        batch: DeviceLogBatch,
    },
    Error {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        code: Option<String>,
        message: String,
    },
}

/// Capped exponential reconnect delay: `1s -> 2s -> 4s -> 8s -> 16s -> 30s`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReconnectBackoff {
    current: Duration,
}

impl Default for ReconnectBackoff {
    fn default() -> Self {
        Self::new()
    }
}

impl ReconnectBackoff {
    pub const fn new() -> Self {
        Self {
            current: Duration::from_secs(1),
        }
    }

    pub fn next_delay(&mut self) -> Duration {
        let delay = self.current;
        self.current = self.current.saturating_mul(2).min(Duration::from_secs(30));
        delay
    }

    pub fn reset(&mut self) {
        self.current = Duration::from_secs(1);
    }
}

/// Registered WebSocket session with the Hub broker.
pub struct AgentWsSession {
    socket: WebSocketStream<HubStream>,
    asset_id: String,
    session_id: u64,
    features: Vec<String>,
    negotiated_kx: Option<NamedGroup>,
}

impl AgentWsSession {
    pub fn asset_id(&self) -> &str {
        &self.asset_id
    }
    pub fn session_id(&self) -> u64 {
        self.session_id
    }
    /// Whether the Hub said that it takes `feature`. An older Hub says nothing.
    pub fn hub_takes(&self, feature: &str) -> bool {
        self.features.iter().any(|known| known == feature)
    }
    /// TLS key exchange group negotiated on `wss://`, or `None` on `ws://`.
    pub fn negotiated_kx(&self) -> Option<NamedGroup> {
        self.negotiated_kx
    }
    pub async fn send_heartbeat(&mut self, data: HeartbeatData) -> Result<(), WsTransportError> {
        send_ws(&mut self.socket, &AgentWsFrame::Heartbeat { data }).await
    }
    pub async fn send_reply(
        &mut self,
        request_id: impl Into<String>,
        reply: AgentCommandReply,
    ) -> Result<(), WsTransportError> {
        let frame = AgentWsFrame::Reply {
            request_id: request_id.into(),
            reply,
        };
        send_ws(&mut self.socket, &frame).await
    }
    pub async fn send_frame(&mut self, frame: &AgentWsFrame) -> Result<(), WsTransportError> {
        send_ws(&mut self.socket, frame).await
    }
    pub async fn recv_frame(&mut self) -> Result<Option<AgentWsFrame>, WsTransportError> {
        recv_ws(&mut self.socket).await
    }
    pub async fn close(&mut self) -> Result<(), WsTransportError> {
        match self.socket.close(None).await {
            Ok(())
            | Err(tungstenite::Error::ConnectionClosed | tungstenite::Error::AlreadyClosed) => {
                Ok(())
            }
            Err(err) => Err(WsTransportError::WebSocket(err.to_string())),
        }
    }
}

type Res<T> = Result<T, WsTransportError>;

fn prepare_request(cfg: &WsTransportConfig) -> Res<(Endpoint, http::Request<()>)> {
    use WsTransportError as E;
    let uri: Uri = cfg.url.parse().map_err(|e| E::InvalidUrl(format!("{e}")))?;
    let scheme = uri
        .scheme_str()
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    if scheme != "ws" && scheme != "wss" {
        return Err(E::InvalidScheme(scheme));
    }
    if uri.authority().is_some_and(|a| a.as_str().contains('@')) {
        return Err(E::InvalidUrl("embedded credentials are forbidden".into()));
    }
    let ep = Endpoint::from_uri(&uri).map_err(|_| E::InvalidUrl("missing host".into()))?;
    let (token, asset) = (cfg.agent_token.trim(), cfg.asset_id.trim());
    if token.is_empty() || asset.is_empty() || cfg.connect_timeout.is_zero() {
        return Err(E::InvalidConfig("token, asset_id, and timeout must be set"));
    }
    let mut req = uri
        .into_client_request()
        .map_err(|e| E::WebSocket(e.to_string()))?;
    let auth = HeaderValue::from_str(&format!("Bearer {token}"))
        .map_err(|_| E::InvalidConfig("invalid agent_token header"))?;
    req.headers_mut().insert("authorization", auth);
    Ok((ep, req))
}

async fn dial_stream(
    ep: &Endpoint,
    ca_pem: Option<&str>,
    strict_pq: bool,
) -> Res<(HubStream, Option<NamedGroup>)> {
    use WsTransportError as E;
    let tcp = TcpStream::connect((ep.host.as_str(), ep.port))
        .await
        .map_err(E::Connect)?;
    let _ = tcp.set_nodelay(true);
    if !ep.secure {
        return Ok((HubStream::Plain(tcp), None));
    }
    let roots = match ca_pem {
        Some(pem) => root_cert_store_from_pem(pem.as_bytes())?,
        None => native_root_cert_store()?,
    };
    let tls_cfg = Arc::new(pq_client_config(roots, strict_pq)?);
    let name = ServerName::try_from(ep.host.clone())
        .map_err(|_| E::InvalidUrl("invalid TLS name".into()))?;
    let tls = TlsConnector::from(tls_cfg)
        .connect(name, tcp)
        .await
        .map_err(|e| E::Tls(e.to_string()))?;
    let kx = tls
        .get_ref()
        .1
        .negotiated_key_exchange_group()
        .map(|g| g.name());
    if strict_pq && !matches!(kx, Some(g) if is_post_quantum_kx(g)) {
        return Err(E::DowngradeRejected(kx));
    }
    Ok((HubStream::Tls(Box::new(tls)), kx))
}

/// Connects to the Hub over `ws://` or PQ TLS 1.3 `wss://`, sends `Register`, and awaits `Registered`.
pub async fn connect_and_register(
    cfg: &WsTransportConfig,
) -> Result<AgentWsSession, WsTransportError> {
    use WsTransportError as E;
    let (ep, req) = prepare_request(cfg)?;
    let ws_cfg = WebSocketConfig::default()
        .max_message_size(Some(MAX_WS_FRAME_BYTES))
        .max_frame_size(Some(MAX_WS_FRAME_BYTES));
    let work = async {
        let (stream, kx) = dial_stream(&ep, cfg.ca_pem.as_deref(), cfg.strict_pq).await?;
        let (mut socket, _) =
            tokio_tungstenite::client_async_with_config(req, stream, Some(ws_cfg))
                .await
                .map_err(|e| match e {
                    tungstenite::Error::Http(r) => E::HttpStatus(r.status().as_u16()),
                    other => E::WebSocket(other.to_string()),
                })?;
        let reg = AgentWsFrame::Register {
            asset_id: cfg.asset_id.clone(),
            platform: cfg.platform.clone(),
            capabilities: cfg.capabilities.clone(),
        };
        send_ws(&mut socket, &reg).await?;
        match recv_ws(&mut socket).await? {
            Some(AgentWsFrame::Registered {
                asset_id,
                session_id,
                features,
            }) => Ok(AgentWsSession {
                socket,
                asset_id,
                session_id,
                features,
                negotiated_kx: kx,
            }),
            Some(AgentWsFrame::Error { code, message }) => Err(E::ServerError { code, message }),
            Some(_) => Err(E::Protocol("expected registered frame".into())),
            None => Err(E::Closed),
        }
    };
    tokio::time::timeout(cfg.connect_timeout, work)
        .await
        .map_err(|_| E::Timeout)?
}

async fn recv_ws<S: AsyncRead + AsyncWrite + Unpin>(
    ws: &mut WebSocketStream<S>,
) -> Res<Option<AgentWsFrame>> {
    use WsTransportError as E;
    loop {
        let Some(res) = ws.next().await else {
            return Ok(None);
        };
        match res.map_err(|e| E::WebSocket(e.to_string()))? {
            WsMessage::Text(t) if t.len() > MAX_WS_FRAME_BYTES => return Err(E::PayloadTooLarge),
            WsMessage::Text(t) => {
                return serde_json::from_str(t.as_str())
                    .map(Some)
                    .map_err(|e| E::Protocol(e.to_string()));
            }
            WsMessage::Binary(_) => return Err(E::Protocol("expected JSON".into())),
            WsMessage::Ping(_) | WsMessage::Pong(_) | WsMessage::Frame(_) => continue,
            WsMessage::Close(_) => return Ok(None),
        }
    }
}

async fn send_ws<S: AsyncRead + AsyncWrite + Unpin>(
    ws: &mut WebSocketStream<S>,
    frame: &AgentWsFrame,
) -> Res<()> {
    use WsTransportError as E;
    let raw = serde_json::to_string(frame).map_err(|e| E::Protocol(e.to_string()))?;
    if raw.len() > MAX_WS_FRAME_BYTES {
        return Err(E::PayloadTooLarge);
    }
    ws.send(WsMessage::text(raw))
        .await
        .map_err(|e| E::WebSocket(e.to_string()))
}

#[cfg(test)]
mod tests;
