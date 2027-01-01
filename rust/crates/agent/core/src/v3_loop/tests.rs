//! Tests for the v3 agent loop against a mock Hub.

use futures_util::{SinkExt, StreamExt};
use labtether_pq_crypto::pq_server_config;
use rcgen::{BasicConstraints, CertificateParams, CertifiedIssuer, IsCa, KeyPair};
use rustls::pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer};
use rustls::{NamedGroup, ProtocolVersion};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::TlsAcceptor;
use tokio_rustls::server::TlsStream;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tokio_tungstenite::tungstenite::handshake::server::{Request, Response};

use super::*;

mod credential;
mod logs;
mod stop;

const TEST_TOKEN: &str = "tok-example-v3-loop";

struct StaticHeartbeat;

impl V3HeartbeatProvider for StaticHeartbeat {
    fn sample(&self) -> HeartbeatData {
        HeartbeatData {
            asset_id: "node-1".to_owned(),
            platform: "linux".to_owned(),
            ..Default::default()
        }
    }
}

struct EchoExecutor;

impl V3CommandExecutor for EchoExecutor {
    fn execute(&self, command: CommandRequestData) -> AgentCommandReply {
        AgentCommandReply {
            status: "ok".to_owned(),
            output: format!("ran:{}", command.command),
            exit_code: Some(0),
        }
    }
}

fn test_config(
    url: String,
    ca_pem: Option<String>,
    strict_pq: bool,
    max_reconnect_attempts: Option<u32>,
) -> V3AgentLoopConfig {
    V3AgentLoopConfig {
        transport: WsTransportConfig {
            url,
            agent_token: TEST_TOKEN.to_owned(),
            asset_id: "node-1".to_owned(),
            hostname: "lab-host-01".to_owned(),
            platform: "linux".to_owned(),
            capabilities: vec!["power".to_owned()],
            ca_pem,
            strict_pq,
            connect_timeout: Duration::from_secs(2),
        },
        access: DeviceAccess::token_only(TEST_TOKEN),
        heartbeat_interval: Duration::from_secs(60),
        max_reconnect_attempts,
        link: None,
    }
}

fn test_pki() -> (String, TlsAcceptor) {
    let mut ca_params = CertificateParams::new(Vec::<String>::new()).unwrap();
    ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    let ca = CertifiedIssuer::self_signed(ca_params, KeyPair::generate().unwrap()).unwrap();
    let leaf_key = KeyPair::generate().unwrap();
    let leaf_params =
        CertificateParams::new(vec!["localhost".to_owned(), "127.0.0.1".to_owned()]).unwrap();
    let cert = leaf_params.signed_by(&leaf_key, &ca).unwrap();
    let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(leaf_key.serialize_der()));
    let server_cfg = pq_server_config(vec![cert.der().clone()], key, true).unwrap();
    (ca.pem(), TlsAcceptor::from(Arc::new(server_cfg)))
}

async fn send_frame<S: AsyncRead + AsyncWrite + Unpin>(
    ws: &mut WebSocketStream<S>,
    frame: &AgentWsFrame,
) {
    let raw = serde_json::to_string(frame).unwrap();
    ws.send(WsMessage::text(raw)).await.unwrap();
}

async fn recv_frame<S: AsyncRead + AsyncWrite + Unpin>(
    ws: &mut WebSocketStream<S>,
) -> Option<AgentWsFrame> {
    loop {
        match ws.next().await?.unwrap() {
            WsMessage::Text(text) => return Some(serde_json::from_str(text.as_str()).unwrap()),
            WsMessage::Ping(_) | WsMessage::Pong(_) | WsMessage::Frame(_) => continue,
            WsMessage::Close(_) => return None,
            other => panic!("unexpected WebSocket frame: {other:?}"),
        }
    }
}

async fn accept_pq(
    listener: &TcpListener,
    acceptor: &TlsAcceptor,
) -> WebSocketStream<TlsStream<TcpStream>> {
    accept_secret(listener, acceptor, TEST_TOKEN).await
}

async fn accept_secret(
    listener: &TcpListener,
    acceptor: &TlsAcceptor,
    secret: &str,
) -> WebSocketStream<TlsStream<TcpStream>> {
    let (tcp, _) = listener.accept().await.unwrap();
    let tls = acceptor.accept(tcp).await.unwrap();
    let (_, conn) = tls.get_ref();
    assert_eq!(conn.protocol_version(), Some(ProtocolVersion::TLSv1_3));
    assert_eq!(
        conn.negotiated_key_exchange_group().map(|g| g.name()),
        Some(NamedGroup::X25519MLKEM768)
    );
    let check_auth = |req: &Request, resp: Response| {
        let auth = req
            .headers()
            .get("authorization")
            .and_then(|v| v.to_str().ok());
        assert_eq!(auth, Some(format!("Bearer {secret}").as_str()));
        Ok(resp)
    };
    tokio_tungstenite::accept_hdr_async(tls, check_auth)
        .await
        .unwrap()
}

async fn pq_listener() -> (TcpListener, String, String, TlsAcceptor) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("wss://{}/ws", listener.local_addr().unwrap());
    let (ca_pem, acceptor) = test_pki();
    (listener, url, ca_pem, acceptor)
}

async fn run_loop(cfg: V3AgentLoopConfig, shutdown: watch::Receiver<bool>) -> V3LoopStats {
    let fut = run_v3_agent_loop(
        cfg,
        Arc::new(StaticHeartbeat),
        Arc::new(EchoExecutor),
        shutdown,
    );
    tokio::time::timeout(Duration::from_secs(15), fut)
        .await
        .unwrap()
}

async fn expect_heartbeat<S: AsyncRead + AsyncWrite + Unpin>(ws: &mut WebSocketStream<S>) {
    let hb = recv_frame(ws).await;
    assert!(matches!(hb, Some(AgentWsFrame::Heartbeat { data }) if data.asset_id == "node-1"));
}

async fn register_session<S: AsyncRead + AsyncWrite + Unpin>(
    ws: &mut WebSocketStream<S>,
    session_id: u64,
) {
    let Some(AgentWsFrame::Register {
        asset_id, platform, ..
    }) = recv_frame(ws).await
    else {
        panic!("expected Register frame");
    };
    assert_eq!((asset_id.as_str(), platform.as_str()), ("node-1", "linux"));
    let frame = AgentWsFrame::Registered {
        asset_id,
        session_id,
        features: Vec::new(),
    };
    send_frame(ws, &frame).await;
}

/// Risk: logging `V3AgentLoopConfig` could expose the agent bearer token.
#[test]
fn debug_redacts_transport_token() {
    let cfg = test_config("wss://hub.example.com/ws".to_owned(), None, true, None);
    let rendered = format!("{cfg:?}");
    assert!(!rendered.contains(TEST_TOKEN) && rendered.contains("[redacted]"));
}

/// Risk: pre-signaled shutdown could still open a socket or attempt reconnects.
#[tokio::test]
async fn exits_immediately_when_shutdown_starts_true() {
    let (_tx, rx) = watch::channel(true);
    let cfg = test_config("ws://127.0.0.1:1/ws".to_owned(), None, false, Some(5));
    assert_eq!(run_loop(cfg, rx).await, V3LoopStats::default());
}

/// Risk: v3 loop could regress PQ handshake, initial heartbeat, command dispatch, or shutdown stats.
#[tokio::test]
async fn pq_wss_heartbeat_command_reply_and_clean_shutdown() {
    let (listener, url, ca_pem, acceptor) = pq_listener().await;
    let (shutdown_tx, shutdown_rx) = watch::channel(false);

    let server = tokio::spawn(async move {
        let mut ws = accept_pq(&listener, &acceptor).await;
        register_session(&mut ws, 1).await;
        expect_heartbeat(&mut ws).await;
        let cmd = AgentWsFrame::Command {
            request_id: "cmd-1".to_owned(),
            command: CommandRequestData {
                command: "uptime".to_owned(),
                ..Default::default()
            },
        };
        send_frame(&mut ws, &cmd).await;
        let want = AgentWsFrame::Reply {
            request_id: "cmd-1".to_owned(),
            reply: AgentCommandReply {
                status: "ok".to_owned(),
                output: "ran:uptime".to_owned(),
                exit_code: Some(0),
            },
        };
        assert_eq!(recv_frame(&mut ws).await, Some(want));
        shutdown_tx.send(true).unwrap();
        assert!(recv_frame(&mut ws).await.is_none());
    });

    let stats = run_loop(test_config(url, Some(ca_pem), true, Some(2)), shutdown_rx).await;
    server.await.unwrap();
    let want = V3LoopStats {
        connections: 1,
        heartbeats_sent: 1,
        commands_handled: 1,
        reconnect_errors: 0,
    };
    assert_eq!(stats, want);
}

/// Risk: dropped Hub connection could stall the agent instead of backing off and reconnecting.
#[tokio::test]
async fn reconnects_after_hub_drops_registered_session() {
    let (listener, url, ca_pem, acceptor) = pq_listener().await;
    let (shutdown_tx, shutdown_rx) = watch::channel(false);

    let server = tokio::spawn(async move {
        let mut first = accept_pq(&listener, &acceptor).await;
        register_session(&mut first, 10).await;
        drop(first);

        let mut second = accept_pq(&listener, &acceptor).await;
        register_session(&mut second, 11).await;
        expect_heartbeat(&mut second).await;
        shutdown_tx.send(true).unwrap();
        assert!(recv_frame(&mut second).await.is_none());
    });

    let started = Instant::now();
    let stats = run_loop(test_config(url, Some(ca_pem), true, None), shutdown_rx).await;
    server.await.unwrap();
    assert!(started.elapsed() >= Duration::from_millis(500));
    assert!(stats.connections >= 2 && stats.heartbeats_sent >= 1);
    assert_eq!(stats.reconnect_errors, 0);
}

/// Risk: missing reconnect cap could loop forever when the Hub port is unreachable.
#[tokio::test]
async fn unreachable_hub_stops_at_max_reconnect_attempts() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    drop(listener);

    let (_tx, rx) = watch::channel(false);
    let cfg = test_config(format!("ws://{addr}/ws"), None, false, Some(2));
    let want = V3LoopStats {
        connections: 0,
        heartbeats_sent: 0,
        commands_handled: 0,
        reconnect_errors: 2,
    };
    assert_eq!(run_loop(cfg, rx).await, want);
}

struct SlowExecutor;

impl V3CommandExecutor for SlowExecutor {
    fn execute(&self, _command: CommandRequestData) -> AgentCommandReply {
        std::thread::sleep(Duration::from_millis(600));
        AgentCommandReply {
            status: "ok".to_owned(),
            ..Default::default()
        }
    }
}

/// Risk: a package update takes minutes. When heartbeats wait for it, the Hub
/// marks the device offline and opens an alert while the update is fine.
#[tokio::test]
async fn heartbeats_continue_while_a_command_runs() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}/ws", listener.local_addr().unwrap());
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let server = tokio::spawn(async move {
        let (tcp, _) = listener.accept().await.unwrap();
        let mut ws = tokio_tungstenite::accept_async(tcp).await.unwrap();
        register_session(&mut ws, 1).await;
        expect_heartbeat(&mut ws).await;
        let cmd = AgentWsFrame::Command {
            request_id: "cmd-slow".to_owned(),
            command: CommandRequestData::default(),
        };
        send_frame(&mut ws, &cmd).await;
        expect_heartbeat(&mut ws).await;
        // The restart reply must still go out when the agent is told to stop.
        shutdown_tx.send(true).unwrap();
        loop {
            match recv_frame(&mut ws).await {
                Some(AgentWsFrame::Heartbeat { .. }) => {}
                Some(AgentWsFrame::Reply { request_id, .. }) => {
                    assert_eq!(request_id, "cmd-slow");
                    break;
                }
                other => panic!("expected the reply, got {other:?}"),
            }
        }
    });
    let mut cfg = test_config(url, None, false, Some(2));
    cfg.heartbeat_interval = Duration::from_millis(50);
    let run = run_v3_agent_loop(
        cfg,
        Arc::new(StaticHeartbeat),
        Arc::new(SlowExecutor),
        shutdown_rx,
    );
    let stats = tokio::time::timeout(Duration::from_secs(15), run)
        .await
        .unwrap();
    server.await.unwrap();
    assert_eq!(stats.commands_handled, 1);
}

/// Risk: during setup an untrusted certificate reads like a network fault, so
/// the person checks cables instead of the CA.
#[tokio::test]
async fn an_untrusted_certificate_is_named_as_such() {
    let (listener, url, _, acceptor) = pq_listener().await;
    let (other_ca, _) = test_pki();
    let server = tokio::spawn(async move {
        let (tcp, _) = listener.accept().await.unwrap();
        let _ = acceptor.accept(tcp).await;
    });
    let (link, mut events) = mpsc::unbounded_channel();
    let (_tx, rx) = watch::channel(false);
    let mut cfg = test_config(url, Some(other_ca), true, Some(1));
    cfg.link = Some(link);
    run_loop(cfg, rx).await;
    server.await.unwrap();
    assert_eq!(
        events.recv().await,
        Some(V3LinkEvent::Failed(
            "The Hub's certificate is not trusted.".to_owned()
        ))
    );
}
