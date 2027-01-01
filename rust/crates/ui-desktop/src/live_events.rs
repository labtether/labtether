//! The event stream of the Hub, over post-quantum TLS like everything else. It says that
//! something changed; the lists themselves still come from the usual requests. Terminals and
//! screens open their sockets here, too.

#[cfg(not(target_family = "wasm"))]
use std::sync::Arc;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use tokio::sync::mpsc;
use url::Url;
#[cfg(not(target_family = "wasm"))]
use {
    http::{HeaderMap, HeaderValue, StatusCode, header::AUTHORIZATION},
    labtether_client_core::remote_view::TICKET_HEADER,
    labtether_pq_crypto::pq_client_config,
    rustls::{ClientConfig, RootCertStore},
    rustls_pki_types::ServerName,
    tokio::io::{AsyncRead, AsyncWrite},
    tokio::net::TcpStream,
    tokio_rustls::TlsConnector,
    tokio_tungstenite::WebSocketStream,
    tokio_tungstenite::tungstenite::{
        Error as WsError, client::IntoClientRequest, protocol::WebSocketConfig,
    },
};

use crate::tasks::time::{sleep, timeout};
#[cfg(target_family = "wasm")]
pub(crate) use crate::web::socket::{EventStream, Message, Socket};
#[cfg(not(target_family = "wasm"))]
pub(crate) use tokio_tungstenite::tungstenite::Message;

const PATH: &str = "/api/v2/events/ws";
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
#[cfg(not(target_family = "wasm"))]
const MAX_MESSAGE_BYTES: usize = 4 * 1024 * 1024;
const LONGEST_PAUSE: Duration = Duration::from_secs(30);

/// After how much silence a connection counts as lost, when the Hub sends a ping before that. A
/// browser answers a ping and does not tell the page, so there only the browser says that a
/// connection was lost.
pub(crate) const fn quiet_limit(seconds: u64) -> Duration {
    Duration::from_secs(if cfg!(target_family = "wasm") {
        24 * 60 * 60
    } else {
        seconds
    })
}

/// What the stream tells the loop that asks for the lists.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HubEvent {
    Connected,
    /// A device came or went, or an alert changed.
    FleetChanged,
    Disconnected,
}

#[derive(Deserialize)]
struct EventName {
    event: String,
}

/// How to open a WebSocket on one Hub, first of all its event stream.
#[cfg(not(target_family = "wasm"))]
#[derive(Clone)]
pub(crate) struct EventStream {
    url: Url,
    authorization: Option<HeaderValue>,
    tls: Arc<ClientConfig>,
    /// Sent along with the token.
    headers: HeaderMap,
}

#[cfg(not(target_family = "wasm"))]
pub(crate) trait Duplex: AsyncRead + AsyncWrite + Send + Unpin {}
#[cfg(not(target_family = "wasm"))]
impl<T: AsyncRead + AsyncWrite + Send + Unpin> Duplex for T {}

#[cfg(not(target_family = "wasm"))]
pub(crate) type Socket = WebSocketStream<Box<dyn Duplex>>;

impl EventStream {
    /// `None` when the address or the token cannot be used. The app then only asks more often.
    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn new(
        hub_url: &str,
        token: Option<&str>,
        roots: RootCertStore,
        strict_pq: bool,
    ) -> Option<Self> {
        let authorization = match token {
            Some(token) => Some(HeaderValue::from_str(&format!("Bearer {token}")).ok()?),
            None => None,
        };
        Some(Self {
            url: events_url(hub_url)?,
            authorization,
            tls: Arc::new(pq_client_config(roots, strict_pq).ok()?),
            headers: HeaderMap::new(),
        })
    }

    /// Listens until nobody wants the events any more, or the Hub refuses this token. After a
    /// lost connection it waits longer and longer, 30 seconds at most.
    pub(crate) async fn listen(self, events: mpsc::UnboundedSender<HubEvent>) {
        let mut pause = Duration::from_secs(1);
        loop {
            match timeout(HANDSHAKE_TIMEOUT, self.open(&self.url)).await {
                Ok(Ok(socket)) => {
                    pause = Duration::from_secs(1);
                    if events.send(HubEvent::Connected).is_err()
                        || !pass_on(socket, &events).await
                        || events.send(HubEvent::Disconnected).is_err()
                    {
                        return;
                    }
                }
                Ok(Err(Refusal::ForGood)) => return,
                Ok(Err(Refusal::ForNow)) | Err(_) => {}
            }
            sleep(pause).await;
            pause = (pause * 2).min(LONGEST_PAUSE);
        }
    }

    /// The same with the ticket for a screen. `None` for one that no Hub gives out.
    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn with_ticket(mut self, ticket: &str) -> Option<Self> {
        let ticket = HeaderValue::from_str(ticket).ok()?;
        self.headers.insert(TICKET_HEADER, ticket);
        Some(self)
    }

    /// A socket at another path of the same Hub, or `None` when the Hub does not give one.
    pub(crate) async fn open_at(&self, path: &str) -> Option<Socket> {
        let (path, query) = path.split_once('?').unwrap_or((path, ""));
        let mut url = self.url.clone();
        let base = url.path().strip_suffix(PATH)?;
        let path = format!("{base}{path}");
        url.set_path(&path);
        url.set_query(Some(query).filter(|query| !query.is_empty()));
        let opened = timeout(HANDSHAKE_TIMEOUT, self.open(&url)).await;
        opened.ok()?.ok()
    }

    #[cfg(not(target_family = "wasm"))]
    async fn open(&self, url: &Url) -> Result<Socket, Refusal> {
        let host = url.host_str().ok_or(Refusal::ForGood)?;
        let host = host.trim_matches(['[', ']']);
        let port = url.port_or_known_default().ok_or(Refusal::ForGood)?;
        let tcp = TcpStream::connect((host, port)).await?;
        let _ = tcp.set_nodelay(true);
        let stream: Box<dyn Duplex> = if url.scheme() == "wss" {
            let name = ServerName::try_from(host.to_owned()).map_err(|_| Refusal::ForGood)?;
            let connector = TlsConnector::from(Arc::clone(&self.tls));
            Box::new(connector.connect(name, tcp).await?)
        } else {
            Box::new(tcp)
        };
        let mut request = url
            .as_str()
            .into_client_request()
            .map_err(|_| Refusal::ForGood)?;
        request.headers_mut().extend(self.headers.clone());
        if let Some(token) = &self.authorization {
            request.headers_mut().insert(AUTHORIZATION, token.clone());
        }
        let limits = WebSocketConfig::default()
            .max_message_size(Some(MAX_MESSAGE_BYTES))
            .max_frame_size(Some(MAX_MESSAGE_BYTES));
        match tokio_tungstenite::client_async_with_config(request, stream, Some(limits)).await {
            Ok((socket, _)) => Ok(socket),
            Err(WsError::Http(answer))
                if matches!(
                    answer.status(),
                    StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN | StatusCode::NOT_FOUND
                ) =>
            {
                Err(Refusal::ForGood)
            }
            Err(_) => Err(Refusal::ForNow),
        }
    }
}

pub(crate) enum Refusal {
    ForNow,
    /// Asking again gives the same answer. A browser does not say when that is so.
    #[cfg_attr(target_family = "wasm", allow(dead_code))]
    ForGood,
}

#[cfg(not(target_family = "wasm"))]
impl From<std::io::Error> for Refusal {
    fn from(_: std::io::Error) -> Self {
        Self::ForNow
    }
}

/// Reads until the connection ends. Returns `false` when nobody listens.
async fn pass_on(mut socket: Socket, events: &mpsc::UnboundedSender<HubEvent>) -> bool {
    while let Some(Ok(message)) = socket.next().await {
        let event = match message {
            Message::Text(text) => serde_json::from_str::<EventName>(text.as_str()).ok(),
            Message::Ping(data) => {
                if socket.send(Message::Pong(data)).await.is_err() {
                    break;
                }
                None
            }
            Message::Close(_) => break,
            _ => None,
        };
        // Heartbeats come all the time and change nothing that a person can see at once.
        let matters = event.is_some_and(|event| {
            matches!(
                event.event.as_str(),
                "agent_connected" | "agent_disconnected" | "alert_changed" | "device_removed"
            )
        });
        if matters && events.send(HubEvent::FleetChanged).is_err() {
            return false;
        }
    }
    true
}

/// "https://hub01:8443" becomes "wss://hub01:8443/api/v2/events/ws".
pub(crate) fn events_url(hub_url: &str) -> Option<Url> {
    let mut url = Url::parse(hub_url).ok()?;
    let scheme = match url.scheme() {
        "http" => "ws",
        "https" => "wss",
        _ => return None,
    };
    url.set_scheme(scheme).ok()?;
    let path = format!("{}{PATH}", url.path().trim_end_matches('/'));
    url.set_path(&path);
    url.set_query(None);
    url.set_fragment(None);
    Some(url)
}

#[cfg(test)]
mod tests {
    use labtether_pq_crypto::{
        load_pem_certs, load_pem_private_key, pq_server_config, root_cert_store_from_pem,
    };
    use rcgen::{BasicConstraints, CertificateParams, CertifiedIssuer, IsCa, KeyPair};
    use rustls::NamedGroup;
    use tokio::net::TcpListener;
    use tokio_rustls::TlsAcceptor;
    use tokio_tungstenite::accept_hdr_async;
    use tokio_tungstenite::tungstenite::handshake::server::{Request, Response};

    use super::*;

    /// Risk: the events go to the wrong address, so the app never hears of a change.
    #[test]
    fn the_address_of_the_events_follows_the_hub() {
        for (hub, events) in [
            ("https://hub01:8443", "wss://hub01:8443/api/v2/events/ws"),
            ("http://[::1]:8080/", "ws://[::1]:8080/api/v2/events/ws"),
        ] {
            assert_eq!(events_url(hub).unwrap().as_str(), events);
        }
    }

    /// Risk: the event stream falls back to TLS without post-quantum key exchange, or does not
    /// send the token.
    #[tokio::test]
    async fn events_come_over_strict_post_quantum_tls_with_the_token() {
        let mut params = CertificateParams::new(Vec::<String>::new()).unwrap();
        params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        let ca = CertifiedIssuer::self_signed(params, KeyPair::generate().unwrap()).unwrap();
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
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (tcp, _) = listener.accept().await.unwrap();
            let tls = acceptor.accept(tcp).await.unwrap();
            let group = tls.get_ref().1.negotiated_key_exchange_group();
            assert_eq!(
                group.map(|group| group.name()),
                Some(NamedGroup::X25519MLKEM768)
            );
            let check = |request: &Request, answer: Response| {
                assert_eq!(request.headers()[AUTHORIZATION], "Bearer demo-token");
                Ok(answer)
            };
            let mut socket = accept_hdr_async(tls, check).await.unwrap();
            for event in [
                r#"{"event":"heartbeat_received","asset_id":"n1"}"#,
                r#"{"event":"from_the_future"}"#,
                r#"{"event":"agent_disconnected","asset_id":"n1"}"#,
            ] {
                socket.send(Message::Text(event.into())).await.unwrap();
            }
            socket.close(None).await.unwrap();
        });
        let roots = root_cert_store_from_pem(ca.pem().as_bytes()).unwrap();
        let hub = format!("https://{address}");
        let stream = EventStream::new(&hub, Some("demo-token"), roots, true).unwrap();
        let (sender, mut events) = mpsc::unbounded_channel();
        let listening = tokio::spawn(stream.listen(sender));
        for expected in [
            HubEvent::Connected,
            HubEvent::FleetChanged,
            HubEvent::Disconnected,
        ] {
            let event = tokio::time::timeout(Duration::from_secs(5), events.recv()).await;
            assert_eq!(event.unwrap(), Some(expected));
        }
        listening.abort();
    }
}
