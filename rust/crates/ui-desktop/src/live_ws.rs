//! Background Tokio WebSocket subscriber bridging post-quantum Hub push events into GPUI.

use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::thread::{self, JoinHandle};
use std::time::Duration;
use std::{fmt, io};

use futures_util::{SinkExt, StreamExt};
use http::{HeaderValue, StatusCode, header::AUTHORIZATION};
use labtether_pq_crypto::{native_root_cert_store, pq_client_config, root_cert_store_from_pem};
use rustls::{ClientConfig, RootCertStore};
use rustls_pki_types::ServerName;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::TcpStream;
use tokio::runtime::Builder as RuntimeBuilder;
use tokio::sync::{Notify, mpsc};
use tokio_rustls::{TlsConnector, client::TlsStream};
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::{
    Error as WsError, Message as WsMessage, client::IntoClientRequest, protocol::WebSocketConfig,
};
use url::Url;

const EVENTS_WS_PATH: &str = "/api/v2/events/ws";
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_WS_MESSAGE_BYTES: usize = 4 * 1024 * 1024;
const WS_BACKOFF_MAX_SECS: u64 = 30;
const ERR_CONNECT: &str = "Could not connect to Hub event stream";

/// Configuration for subscribing to Hub push events over post-quantum `wss://` or loopback `ws://`.
#[derive(Clone)]
pub struct DesktopWsConfig {
    pub ws_url: String,
    pub api_token: Option<String>,
    pub ca_pem: Option<Vec<u8>>,
    pub strict_pq: bool,
}

impl fmt::Debug for DesktopWsConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DesktopWsConfig")
            .field("ws_url", &self.ws_url)
            .field("api_token", &self.api_token.as_ref().map(|_| "[REDACTED]"))
            .field("ca_pem_len", &self.ca_pem.as_ref().map(Vec::len))
            .field("strict_pq", &self.strict_pq)
            .finish()
    }
}

/// Real-time Hub push event compatible with `hub-server`'s `HubEvent`, plus PTY terminal output.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum RealtimePushEvent {
    AgentConnected {
        asset_id: String,
        platform: String,
        #[serde(default)]
        capabilities: Vec<String>,
    },
    AgentDisconnected {
        asset_id: String,
    },
    HeartbeatReceived {
        asset_id: String,
        heartbeat: serde_json::Value,
    },
    AlertChanged {
        asset_id: String,
        active: bool,
        acknowledged: bool,
        summary: String,
    },
    CommandCompleted {
        asset_id: String,
        request_id: String,
        reply: serde_json::Value,
    },
    TerminalOutput {
        session_id: String,
        data: String,
    },
}

/// Notifications emitted by [`LiveWsSubscriber`] for GPUI foreground tasks.
#[derive(Debug, Clone, PartialEq)]
pub enum WsSubscriberUpdate {
    Connected,
    Event(RealtimePushEvent),
    Disconnected(String),
}

/// Capped exponential reconnect backoff spanning `1s..=30s`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct WsReconnectBackoff {
    attempt: u32,
}

impl WsReconnectBackoff {
    pub const fn new() -> Self {
        Self { attempt: 0 }
    }
    pub const fn attempt(&self) -> u32 {
        self.attempt
    }
    pub fn next_delay(&mut self) -> Duration {
        let shift = self.attempt.min(5);
        self.attempt = self.attempt.saturating_add(1);
        Duration::from_secs((1_u64 << shift).min(WS_BACKOFF_MAX_SECS))
    }
    pub fn reset(&mut self) {
        self.attempt = 0;
    }
}

/// Converts an `http://` or `https://` Hub base URL into its `/api/v2/events/ws` WebSocket URL.
pub fn http_url_to_ws_events_url(hub_url: &str) -> Result<String, String> {
    let mut parsed = parse_checked_url(hub_url)?;
    let scheme = match parsed.scheme() {
        "http" => "ws",
        "https" => "wss",
        _ => return Err("Hub URL must use http or https".into()),
    };
    parsed.set_scheme(scheme).map_err(|()| "invalid scheme")?;
    let path = format!("{}{EVENTS_WS_PATH}", parsed.path().trim_end_matches('/'));
    parsed.set_path(&path);
    parsed.set_query(None);
    parsed.set_fragment(None);
    Ok(parsed.into())
}

/// Dedicated background WebSocket subscriber thread with clean shutdown on [`Drop`].
pub struct LiveWsSubscriber {
    shutdown: Arc<Notify>,
    join_handle: Option<JoinHandle<()>>,
}

impl LiveWsSubscriber {
    pub fn start(
        cfg: DesktopWsConfig,
    ) -> Result<(Self, mpsc::UnboundedReceiver<WsSubscriberUpdate>), String> {
        let url = parse_checked_url(&cfg.ws_url)?;
        if !matches!(url.scheme(), "ws" | "wss") {
            return Err("WebSocket URL must use ws or wss".into());
        }
        let token = cfg.api_token.as_deref().map(str::trim);
        let auth = token
            .filter(|t| !t.is_empty())
            .map(|t| HeaderValue::from_str(&format!("Bearer {t}")))
            .transpose()
            .map_err(|_| "API token contains invalid header characters")?;
        let tls = build_tls(&url, &cfg)?;
        let rt = RuntimeBuilder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| format!("runtime failed: {e}"))?;
        let (tx, rx) = mpsc::unbounded_channel();
        let shutdown = Arc::new(Notify::new());
        let sig = Arc::clone(&shutdown);
        let handle = thread::Builder::new()
            .name("labtether-ws-events".into())
            .spawn(move || {
                rt.block_on(async move {
                    let mut backoff = WsReconnectBackoff::new();
                    tokio::select! {
                        biased;
                        _ = sig.notified() => {}
                        _ = async {
                            while let Some(r) = stream_once(&url, &auth, &tls, &tx, &mut backoff).await {
                                if tx.send(WsSubscriberUpdate::Disconnected(r)).is_err() { break; }
                                tokio::time::sleep(backoff.next_delay()).await;
                            }
                        } => {}
                    }
                });
            })
            .map_err(|e| format!("spawn failed: {e}"))?;
        Ok((
            Self {
                shutdown,
                join_handle: Some(handle),
            },
            rx,
        ))
    }
}

impl Drop for LiveWsSubscriber {
    fn drop(&mut self) {
        self.shutdown.notify_one();
        if let Some(h) = self.join_handle.take() {
            let _ = h.join();
        }
    }
}

fn build_tls(url: &Url, cfg: &DesktopWsConfig) -> Result<Option<Arc<ClientConfig>>, String> {
    if url.scheme() != "wss" && cfg.ca_pem.is_none() {
        return Ok(None);
    }
    let roots = match &cfg.ca_pem {
        Some(pem) => root_cert_store_from_pem(pem).map_err(|e| format!("invalid CA: {e}"))?,
        None => native_root_cert_store().unwrap_or_else(|_| RootCertStore::empty()),
    };
    let client = pq_client_config(roots, cfg.strict_pq).map_err(|e| format!("TLS failed: {e}"))?;
    Ok(Some(Arc::new(client)))
}

fn parse_checked_url(raw: &str) -> Result<Url, String> {
    let trimmed = raw.trim();
    if raw.chars().any(char::is_control)
        || trimmed.is_empty()
        || trimmed.chars().any(char::is_whitespace)
    {
        return Err("Hub URL is invalid".into());
    }
    let (_, rest) = trimmed.split_once("://").ok_or("missing URL scheme")?;
    if rest
        .split(['/', '?', '#'])
        .next()
        .is_some_and(|a| a.contains('@'))
    {
        return Err("embedded credentials are not allowed".into());
    }
    let url = Url::parse(trimmed).map_err(|_| "Hub URL is invalid")?;
    if url.host_str().is_none() || !url.username().is_empty() || url.password().is_some() {
        return Err("Hub URL must include a valid host".into());
    }
    Ok(url)
}

async fn stream_once(
    url: &Url,
    auth: &Option<HeaderValue>,
    tls: &Option<Arc<ClientConfig>>,
    tx: &mpsc::UnboundedSender<WsSubscriberUpdate>,
    backoff: &mut WsReconnectBackoff,
) -> Option<String> {
    let mut ws = match tokio::time::timeout(HANDSHAKE_TIMEOUT, open_ws(url, auth, tls)).await {
        Ok(Ok(ws)) => ws,
        Ok(Err(reason)) => return Some(reason),
        Err(_) => return Some("Hub event stream timed out".into()),
    };
    backoff.reset();
    if tx.send(WsSubscriberUpdate::Connected).is_err() {
        return None;
    }
    while let Some(frame) = ws.next().await {
        let event = match frame {
            Ok(WsMessage::Text(t)) => serde_json::from_str(t.as_str()).ok(),
            Ok(WsMessage::Binary(b)) => serde_json::from_slice(b.as_ref()).ok(),
            Ok(WsMessage::Ping(d)) => {
                if ws.send(WsMessage::Pong(d)).await.is_err() {
                    return Some("Event stream connection lost".into());
                }
                None
            }
            Ok(WsMessage::Close(_)) => return Some("Hub closed the event stream".into()),
            Ok(WsMessage::Pong(_) | WsMessage::Frame(_)) => None,
            Err(_) => return Some("Event stream connection lost".into()),
        };
        if let Some(ev) = event
            && tx.send(WsSubscriberUpdate::Event(ev)).is_err()
        {
            return None;
        }
    }
    Some("Hub closed the event stream".into())
}

async fn open_ws(
    url: &Url,
    auth: &Option<HeaderValue>,
    tls: &Option<Arc<ClientConfig>>,
) -> Result<WebSocketStream<WsStream>, String> {
    let host = url
        .host_str()
        .ok_or("missing host")?
        .trim_matches(['[', ']']);
    let port = url.port_or_known_default().ok_or("missing port")?;
    let tcp = TcpStream::connect((host, port))
        .await
        .map_err(|_| ERR_CONNECT)?;
    let _ = tcp.set_nodelay(true);
    let stream = match (url.scheme() == "wss", tls) {
        (true, Some(cfg)) => {
            let name = ServerName::try_from(host.to_owned()).map_err(|_| "invalid host")?;
            let s = TlsConnector::from(Arc::clone(cfg))
                .connect(name, tcp)
                .await
                .map_err(|e| {
                    let err = e.get_ref().and_then(|i| i.downcast_ref::<rustls::Error>());
                    if matches!(err, Some(rustls::Error::InvalidCertificate(_))) {
                        "Hub certificate is not trusted"
                    } else {
                        ERR_CONNECT
                    }
                })?;
            WsStream::Tls(Box::new(s))
        }
        (true, None) => return Err("TLS setup failed".into()),
        (false, _) => WsStream::Plain(tcp),
    };
    let mut req = url
        .as_str()
        .into_client_request()
        .map_err(|_| ERR_CONNECT)?;
    if let Some(hdr) = auth {
        req.headers_mut().insert(AUTHORIZATION, hdr.clone());
    }
    let lim = Some(MAX_WS_MESSAGE_BYTES);
    let cfg = WebSocketConfig::default()
        .max_message_size(lim)
        .max_frame_size(lim);
    tokio_tungstenite::client_async_with_config(req, stream, Some(cfg))
        .await
        .map(|(s, _)| s)
        .map_err(|e| match e {
            WsError::Http(r)
                if matches!(r.status(), StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN) =>
            {
                "Hub authentication failed".into()
            }
            WsError::Http(_) => "Hub rejected the event stream".into(),
            _ => ERR_CONNECT.into(),
        })
}

enum WsStream {
    Plain(TcpStream),
    Tls(Box<TlsStream<TcpStream>>),
}

impl AsyncRead for WsStream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        b: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Plain(s) => Pin::new(s).poll_read(cx, b),
            Self::Tls(s) => Pin::new(s.as_mut()).poll_read(cx, b),
        }
    }
}

impl AsyncWrite for WsStream {
    fn poll_write(self: Pin<&mut Self>, cx: &mut Context<'_>, b: &[u8]) -> Poll<io::Result<usize>> {
        match self.get_mut() {
            Self::Plain(s) => Pin::new(s).poll_write(cx, b),
            Self::Tls(s) => Pin::new(s.as_mut()).poll_write(cx, b),
        }
    }
    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Plain(s) => Pin::new(s).poll_flush(cx),
            Self::Tls(s) => Pin::new(s.as_mut()).poll_flush(cx),
        }
    }
    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Plain(s) => Pin::new(s).poll_shutdown(cx),
            Self::Tls(s) => Pin::new(s.as_mut()).poll_shutdown(cx),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use labtether_pq_crypto::{load_pem_certs, load_pem_private_key, pq_server_config};
    use rcgen::{BasicConstraints, CertificateParams, CertifiedIssuer, IsCa, KeyPair};
    use rustls::NamedGroup;
    use tokio::net::TcpListener;
    use tokio::sync::oneshot;
    use tokio_rustls::TlsAcceptor;
    use tokio_tungstenite::accept_hdr_async;
    use tokio_tungstenite::tungstenite::handshake::server::{Request, Response};

    fn ev(raw: &str) -> RealtimePushEvent {
        serde_json::from_str(raw).unwrap()
    }
    async fn recv(rx: &mut mpsc::UnboundedReceiver<WsSubscriberUpdate>) -> WsSubscriberUpdate {
        tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .unwrap()
            .unwrap()
    }

    /// Risk: invalid scheme conversion or embedded credentials could misroute event streams.
    #[test]
    fn converts_http_and_https_urls_and_rejects_invalid_inputs() {
        let f = http_url_to_ws_events_url;
        assert_eq!(
            f("http://192.0.2.10:8080").unwrap(),
            "ws://192.0.2.10:8080/api/v2/events/ws"
        );
        assert_eq!(
            f("https://hub.example.test:8443/sub/?a=1#f").unwrap(),
            "wss://hub.example.test:8443/sub/api/v2/events/ws"
        );
        assert_eq!(
            f("http://[::1]:8080/").unwrap(),
            "ws://[::1]:8080/api/v2/events/ws"
        );
        let bad = [
            "",
            "ftp://h",
            "ws://h",
            "wss://h",
            "http:///",
            "http://u:p@h",
            "https://h\n",
        ];
        for u in bad {
            assert!(f(u).is_err(), "{u:?}");
        }
    }

    /// Risk: derived `Debug` on `DesktopWsConfig` would leak API tokens or raw CA PEM bytes.
    #[test]
    fn debug_redacts_api_token_and_ca_bytes() {
        let cfg = DesktopWsConfig {
            ws_url: "wss://hub.example.test/api/v2/events/ws".into(),
            api_token: Some("demo-secret".into()),
            ca_pem: Some(b"PEM".to_vec()),
            strict_pq: true,
        };
        let s = format!("{cfg:?}");
        assert!(!s.contains("demo-secret") && s.contains("[REDACTED]") && !s.contains("PEM"));
    }

    /// Risk: unbounded reconnect backoff or missing reset leaves desktop clients offline.
    #[test]
    fn reconnect_backoff_caps_at_30s_and_resets() {
        let mut b = WsReconnectBackoff::new();
        assert_eq!(
            [0; 7].map(|_| b.next_delay().as_secs()),
            [1, 2, 4, 8, 16, 30, 30]
        );
        b.reset();
        assert_eq!((b.attempt(), b.next_delay().as_secs()), (0, 1));
    }

    /// Risk: wire drift from `hub-server`'s `HubEvent` or `TerminalOutput` drops live updates.
    #[test]
    fn deserializes_all_hub_event_variants_and_terminal_output() {
        for raw in [
            r#"{"event":"agent_connected","asset_id":"n1","platform":"linux","capabilities":["terminal"]}"#,
            r#"{"event":"agent_disconnected","asset_id":"n1"}"#,
            r#"{"event":"heartbeat_received","asset_id":"n1","heartbeat":{"asset_id":"n1","name":"pve01"}}"#,
            r#"{"event":"alert_changed","asset_id":"n1","active":true,"acknowledged":false,"summary":"CPU high"}"#,
            r#"{"event":"command_completed","asset_id":"n1","request_id":"r1","reply":{"status":"ok","output":"done","exit_code":0}}"#,
            r#"{"event":"terminal_output","session_id":"s1","data":"ok\n"}"#,
        ] {
            let parsed = ev(raw);
            assert_eq!(ev(&serde_json::to_string(&parsed).unwrap()), parsed);
        }
    }

    /// Risk: `LiveWsSubscriber` fails strict PQ `X25519MLKEM768`, drops auth/events, or hangs on `Drop`.
    #[tokio::test]
    async fn subscriber_receives_events_over_strict_pq_wss_loopback() {
        let mut ca_p = CertificateParams::new(Vec::<String>::new()).unwrap();
        ca_p.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        let ca = CertifiedIssuer::self_signed(ca_p, KeyPair::generate().unwrap()).unwrap();
        let key = KeyPair::generate().unwrap();
        let cert = CertificateParams::new(vec!["127.0.0.1".into()])
            .unwrap()
            .signed_by(&key, &ca)
            .unwrap();
        let tls = pq_server_config(
            load_pem_certs(cert.pem().as_bytes()).unwrap(),
            load_pem_private_key(key.serialize_pem().as_bytes()).unwrap(),
            true,
        )
        .unwrap();
        let acceptor = TlsAcceptor::from(Arc::new(tls));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (auth_tx, auth_rx) = oneshot::channel();
        let pushed = [
            r#"{"event":"agent_disconnected","asset_id":"node-nas01"}"#,
            r#"{"event":"terminal_output","session_id":"s1","data":"ok\r\n"}"#,
        ];
        let server = tokio::spawn(async move {
            let (tcp, _) = listener.accept().await.unwrap();
            let tls = acceptor.accept(tcp).await.unwrap();
            let kx = tls.get_ref().1.negotiated_key_exchange_group();
            assert_eq!(kx.map(|g| g.name()), Some(NamedGroup::X25519MLKEM768));
            let mut tx = Some(auth_tx);
            let mut ws = accept_hdr_async(tls, move |req: &Request, resp: Response| {
                let h = req
                    .headers()
                    .get(AUTHORIZATION)
                    .and_then(|v| v.to_str().ok());
                if let Some(ch) = tx.take() {
                    let _ = ch.send(h.map(str::to_owned));
                }
                Ok(resp)
            })
            .await
            .unwrap();
            for raw in [r#"{"event":"future_unknown"}"#, pushed[0], pushed[1]] {
                ws.send(WsMessage::Text(raw.into())).await.unwrap();
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        });
        let (sub, mut rx) = LiveWsSubscriber::start(DesktopWsConfig {
            ws_url: format!("wss://{addr}/api/v2/events/ws"),
            api_token: Some("loopback-token".into()),
            ca_pem: Some(ca.pem().into_bytes()),
            strict_pq: true,
        })
        .unwrap();
        assert_eq!(recv(&mut rx).await, WsSubscriberUpdate::Connected);
        assert_eq!(
            auth_rx.await.unwrap().as_deref(),
            Some("Bearer loopback-token")
        );
        for raw in pushed {
            assert_eq!(recv(&mut rx).await, WsSubscriberUpdate::Event(ev(raw)));
        }
        drop(sub);
        server.await.unwrap();
    }
}
