//! Unified v3 post-quantum WebSocket agent runtime loop.
//!
//! Connects [`ws_transport::connect_and_register`] with [`ReconnectBackoff`],
//! periodic [`HeartbeatData`] emission, blocking command execution via
//! [`V3CommandExecutor`], and graceful `watch::Receiver<bool>` shutdown.

use std::sync::Arc;
use std::time::Duration;

use labtether_protocol::{CommandRequestData, HeartbeatData};
use tokio::sync::watch;
use tokio::time::{Instant, MissedTickBehavior};

use crate::ws_transport::{
    self, AgentCommandReply, AgentWsFrame, AgentWsSession, ReconnectBackoff, WsTransportConfig,
};

const MIN_HEARTBEAT_INTERVAL: Duration = Duration::from_millis(50);
const CLOSE_TIMEOUT: Duration = Duration::from_secs(2);

/// Configuration for [`run_v3_agent_loop`].
#[derive(Clone, Debug)]
pub struct V3AgentLoopConfig {
    pub transport: WsTransportConfig,
    pub heartbeat_interval: Duration,
    pub max_reconnect_attempts: Option<u32>,
}

/// Counters returned when [`run_v3_agent_loop`] exits.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct V3LoopStats {
    pub connections: u64,
    pub heartbeats_sent: u64,
    pub commands_handled: u64,
    pub reconnect_errors: u64,
}

/// Executes inbound Hub commands on Tokio's blocking worker pool.
pub trait V3CommandExecutor: Send + Sync + 'static {
    fn execute(&self, command: CommandRequestData) -> AgentCommandReply;
}

/// Supplies heartbeat payloads sent on connect and each heartbeat interval.
pub trait V3HeartbeatProvider: Send + Sync + 'static {
    fn sample(&self) -> HeartbeatData;
}

enum SessionOutcome {
    Shutdown,
    Disconnected,
}

async fn wait_for_shutdown(shutdown: &mut watch::Receiver<bool>) {
    while !*shutdown.borrow_and_update() {
        if shutdown.changed().await.is_err() {
            return;
        }
    }
}

async fn wait_backoff(
    backoff: &mut ReconnectBackoff,
    shutdown: &mut watch::Receiver<bool>,
) -> bool {
    let delay = backoff.next_delay();
    tokio::select! {
        biased;
        () = wait_for_shutdown(shutdown) => false,
        () = tokio::time::sleep(delay) => true,
    }
}

async fn close_session(session: &mut AgentWsSession) {
    match tokio::time::timeout(CLOSE_TIMEOUT, session.close()).await {
        Ok(Ok(())) => {}
        Ok(Err(err)) => log::warn!("v3 WebSocket close failed: {err}"),
        Err(_) => log::warn!("v3 WebSocket close timed out"),
    }
}

async fn handle_command(
    session: &mut AgentWsSession,
    executor: &Arc<dyn V3CommandExecutor>,
    request_id: String,
    command: CommandRequestData,
) -> bool {
    let exec = Arc::clone(executor);
    let reply = match tokio::task::spawn_blocking(move || exec.execute(command)).await {
        Ok(reply) => reply,
        Err(err) => {
            log::error!("v3 command execution task failed: {err}");
            AgentCommandReply {
                status: "error".to_owned(),
                output: "command execution failed".to_owned(),
                exit_code: None,
            }
        }
    };
    if let Err(err) = session.send_reply(request_id, reply).await {
        log::warn!("v3 command reply send failed: {err}");
        return false;
    }
    true
}

async fn run_session(
    mut session: AgentWsSession,
    heartbeat_interval: Duration,
    heartbeat_provider: &Arc<dyn V3HeartbeatProvider>,
    executor: &Arc<dyn V3CommandExecutor>,
    shutdown: &mut watch::Receiver<bool>,
    stats: &mut V3LoopStats,
) -> SessionOutcome {
    if *shutdown.borrow() {
        close_session(&mut session).await;
        return SessionOutcome::Shutdown;
    }
    if let Err(err) = session.send_heartbeat(heartbeat_provider.sample()).await {
        log::warn!("v3 initial heartbeat send failed: {err}");
        return SessionOutcome::Disconnected;
    }
    stats.heartbeats_sent += 1;

    let interval = heartbeat_interval.max(MIN_HEARTBEAT_INTERVAL);
    let mut ticker = tokio::time::interval_at(Instant::now() + interval, interval);
    ticker.set_missed_tick_behavior(MissedTickBehavior::Skip);

    loop {
        tokio::select! {
            biased;
            () = wait_for_shutdown(shutdown) => {
                close_session(&mut session).await;
                return SessionOutcome::Shutdown;
            }
            _ = ticker.tick() => {
                if let Err(err) = session.send_heartbeat(heartbeat_provider.sample()).await {
                    log::warn!("v3 heartbeat send failed: {err}");
                    return SessionOutcome::Disconnected;
                }
                stats.heartbeats_sent += 1;
            }
            frame = session.recv_frame() => match frame {
                Ok(Some(AgentWsFrame::Command { request_id, command })) => {
                    if !handle_command(&mut session, executor, request_id, command).await {
                        return SessionOutcome::Disconnected;
                    }
                    stats.commands_handled += 1;
                }
                Ok(Some(AgentWsFrame::Error { message })) => {
                    log::warn!("v3 Hub sent error frame: {message}");
                }
                Ok(Some(_)) => {}
                Ok(None) => {
                    log::info!("v3 Hub closed WebSocket session");
                    return SessionOutcome::Disconnected;
                }
                Err(err) => {
                    log::warn!("v3 WebSocket receive failed: {err}");
                    return SessionOutcome::Disconnected;
                }
            },
        }
    }
}

/// Runs the v3 agent WebSocket session and reconnect loop until shutdown or attempt cap.
pub async fn run_v3_agent_loop(
    cfg: V3AgentLoopConfig,
    heartbeat_provider: Arc<dyn V3HeartbeatProvider>,
    executor: Arc<dyn V3CommandExecutor>,
    mut shutdown: watch::Receiver<bool>,
) -> V3LoopStats {
    let mut stats = V3LoopStats::default();
    if *shutdown.borrow() {
        return stats;
    }

    let mut backoff = ReconnectBackoff::new();
    let mut failed_attempts: u32 = 0;

    loop {
        let connect = tokio::select! {
            biased;
            () = wait_for_shutdown(&mut shutdown) => return stats,
            res = ws_transport::connect_and_register(&cfg.transport) => res,
        };
        let session = match connect {
            Ok(session) => session,
            Err(err) => {
                stats.reconnect_errors += 1;
                failed_attempts = failed_attempts.saturating_add(1);
                log::warn!("v3 WebSocket connect failed: {err}");
                if cfg
                    .max_reconnect_attempts
                    .is_some_and(|max| failed_attempts >= max)
                {
                    return stats;
                }
                if !wait_backoff(&mut backoff, &mut shutdown).await {
                    return stats;
                }
                continue;
            }
        };

        backoff.reset();
        failed_attempts = 0;
        stats.connections += 1;

        match run_session(
            session,
            cfg.heartbeat_interval,
            &heartbeat_provider,
            &executor,
            &mut shutdown,
            &mut stats,
        )
        .await
        {
            SessionOutcome::Shutdown => return stats,
            SessionOutcome::Disconnected => {
                if !wait_backoff(&mut backoff, &mut shutdown).await {
                    return stats;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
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
                ca_pem,
                strict_pq,
                connect_timeout: Duration::from_secs(2),
            },
            heartbeat_interval: Duration::from_secs(60),
            max_reconnect_attempts,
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
            assert_eq!(auth, Some("Bearer tok-example-v3-loop"));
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
}
