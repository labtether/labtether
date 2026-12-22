//! Loopback HTTP + WebSocket integration tests for `routes_ws`.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use data_encoding::BASE64;
use futures_util::{SinkExt, StreamExt};
use http::{StatusCode, Uri};
use labtether_hub_core::TokenRegistry;
use labtether_hub_db::{HubStore, MemoryStore};
use labtether_protocol::{CommandRequestData, HeartbeatData};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::{ClientRequestBuilder, Error as WsError, Message as WsMsg};

use crate::ws_broker::{
    AgentBroker, BrokerFrame, CommandOutcome, CommandReply, HubEvent, MAX_TERMINAL_CHUNK_BYTES,
    RealtimeEventBus, TerminalEvent, TerminalSessionBroker,
};

use super::{WsApiState, ws_router};

type ClientSocket = WebSocketStream<TcpStream>;

struct WsTestServer {
    addr: SocketAddr,
    state: WsApiState,
    shutdown: Option<oneshot::Sender<()>>,
}

impl WsTestServer {
    async fn start(state: WsApiState) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind loopback port");
        let addr = listener.local_addr().expect("local addr");
        let app = ws_router(state.clone());
        let (tx, rx) = oneshot::channel();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app)
                .with_graceful_shutdown(async {
                    let _ = rx.await;
                })
                .await;
        });
        Self {
            addr,
            state,
            shutdown: Some(tx),
        }
    }

    async fn connect(&self, path: &str, auth: Option<&str>) -> Result<ClientSocket, WsError> {
        let stream = TcpStream::connect(self.addr)
            .await
            .expect("connect loopback socket");
        let uri: Uri = format!("ws://{}{path}", self.addr)
            .parse()
            .expect("parse ws uri");
        let mut req = ClientRequestBuilder::new(uri);
        if let Some(value) = auth {
            req = req.with_header("Authorization", value);
        }
        tokio_tungstenite::client_async(req, stream)
            .await
            .map(|(socket, _)| socket)
    }
}

impl Drop for WsTestServer {
    fn drop(&mut self) {
        if let Some(tx) = self.shutdown.take() {
            let _ = tx.send(());
        }
    }
}

async fn send_json<T: serde::Serialize>(socket: &mut ClientSocket, value: &T) {
    let text = serde_json::to_string(value).expect("serialize ws payload");
    socket
        .send(WsMsg::text(text))
        .await
        .expect("send ws text frame");
}

async fn recv_json<T: serde::de::DeserializeOwned>(socket: &mut ClientSocket) -> T {
    loop {
        let msg = tokio::time::timeout(Duration::from_secs(2), socket.next())
            .await
            .expect("ws frame timeout")
            .expect("ws stream open")
            .expect("valid ws frame");
        match msg {
            WsMsg::Text(text) => return serde_json::from_str(text.as_str()).expect("decode json"),
            WsMsg::Ping(_) | WsMsg::Pong(_) => continue,
            other => panic!("expected text frame, got {other:?}"),
        }
    }
}

fn assert_http_status(err: WsError, expected: StatusCode, context: &str) {
    match err {
        WsError::Http(resp) => assert_eq!(resp.status(), expected, "{context}"),
        other => panic!("expected HTTP {expected} for {context}, got {other:?}"),
    }
}

/// Risk: upgrading WebSocket routes before validating bearer tokens lets
/// unauthorized callers impersonate agents, read live events, or hijack terminals.
#[tokio::test]
async fn all_ws_routes_reject_missing_and_invalid_bearer_before_upgrade() {
    let store = Arc::new(MemoryStore::new());
    let server =
        WsTestServer::start(WsApiState::with_tokens(store, "api-secret", "agent-secret")).await;
    let _term = server
        .state
        .terminals()
        .open_session("term-01", "lab-node-01", 80, 24)
        .expect("open terminal session");

    let cases = [
        ("/api/v2/agents/ws", "Bearer api-secret"),
        ("/api/v2/events/ws", "Bearer agent-secret"),
        ("/api/v2/terminal/term-01/ws", "Bearer agent-secret"),
    ];

    for (path, wrong_role) in cases {
        let missing = server.connect(path, None).await.expect_err("missing auth");
        assert_http_status(missing, StatusCode::UNAUTHORIZED, path);
        for bad in ["Bearer ", "Bearer wrong", wrong_role] {
            let err = server.connect(path, Some(bad)).await.expect_err("bad auth");
            assert_http_status(err, StatusCode::UNAUTHORIZED, &format!("{path} {bad:?}"));
        }
    }

    server.state.agent_tokens().revoke("agent-secret");
    server.state.api_tokens().revoke("api-secret");
    for (path, token) in [
        ("/api/v2/agents/ws", "Bearer agent-secret"),
        ("/api/v2/events/ws", "Bearer api-secret"),
        ("/api/v2/terminal/term-01/ws", "Bearer api-secret"),
    ] {
        let err = server
            .connect(path, Some(token))
            .await
            .expect_err("revoked auth");
        assert_http_status(err, StatusCode::UNAUTHORIZED, &format!("{path} revoked"));
    }
}

/// Risk: broken agent registration, heartbeat persistence, command correlation,
/// event streaming, or disconnect cleanup breaks live Hub control plane state.
#[tokio::test]
async fn agent_ws_register_events_heartbeat_command_and_disconnect() {
    let store = Arc::new(MemoryStore::new());
    let server = WsTestServer::start(WsApiState::with_tokens(
        store.clone(),
        "api-tok",
        "agent-tok",
    ))
    .await;

    let mut events_ws = server
        .connect("/api/v2/events/ws", Some("Bearer api-tok"))
        .await
        .expect("connect events ws");
    events_ws
        .send(WsMsg::Ping(vec![1, 2, 3].into()))
        .await
        .expect("send ping");
    match tokio::time::timeout(Duration::from_secs(2), events_ws.next())
        .await
        .expect("pong timeout")
        .expect("events open")
        .expect("valid pong")
    {
        WsMsg::Pong(payload) => assert_eq!(payload.as_ref(), &[1, 2, 3]),
        other => panic!("expected Pong, got {other:?}"),
    }

    let mut agent_ws = server
        .connect("/api/v2/agents/ws", Some("Bearer agent-tok"))
        .await
        .expect("connect agent ws");
    send_json(
        &mut agent_ws,
        &BrokerFrame::Register {
            asset_id: "Lab-Node-01".to_owned(),
            platform: "linux".to_owned(),
            capabilities: vec!["terminal".to_owned(), "files".to_owned()],
        },
    )
    .await;

    match recv_json::<BrokerFrame>(&mut agent_ws).await {
        BrokerFrame::Registered {
            asset_id,
            session_id,
        } => {
            assert_eq!(asset_id, "lab-node-01");
            assert!(session_id > 0);
        }
        other => panic!("expected Registered frame, got {other:?}"),
    }
    assert_eq!(
        recv_json::<HubEvent>(&mut events_ws).await,
        HubEvent::AgentConnected {
            asset_id: "lab-node-01".to_owned(),
            platform: "linux".to_owned(),
            capabilities: vec!["terminal".to_owned(), "files".to_owned()],
        }
    );

    // Heartbeat carrying a spoofed asset ID must bind to the registered session ID.
    send_json(
        &mut agent_ws,
        &BrokerFrame::Heartbeat {
            data: HeartbeatData {
                asset_id: "spoofed-node".to_owned(),
                name: "nas01".to_owned(),
                status: "degraded".to_owned(),
                platform: "linux".to_owned(),
                ..HeartbeatData::default()
            },
        },
    )
    .await;
    match recv_json::<HubEvent>(&mut events_ws).await {
        HubEvent::HeartbeatReceived {
            asset_id,
            heartbeat,
        } => {
            assert_eq!(asset_id, "lab-node-01");
            assert_eq!(heartbeat.asset_id, "lab-node-01");
            assert_eq!(heartbeat.status, "degraded");
        }
        other => panic!("expected HeartbeatReceived, got {other:?}"),
    }
    assert!(matches!(
        recv_json::<HubEvent>(&mut events_ws).await,
        HubEvent::AlertChanged { active: true, .. }
    ));
    let assets = store.list_assets().await.expect("list persisted assets");
    assert_eq!(assets.len(), 1);
    assert_eq!(assets[0].asset_id, "lab-node-01");
    assert_eq!(assets[0].name, "nas01");
    assert_eq!(assets[0].status, "degraded");
    assert_eq!(assets[0].platform, "linux");
    assert_eq!(assets[0].capabilities, vec!["terminal", "files"]);
    assert!(assets[0].last_seen_unix > 0);

    let agents = Arc::clone(server.state.agents());
    let dispatch = tokio::spawn(async move {
        agents
            .dispatch_command(
                "Lab-Node-01",
                CommandRequestData {
                    command_id: "cmd-01".to_owned(),
                    command: "uname -a".to_owned(),
                    timeout: 5,
                    ..CommandRequestData::default()
                },
                Duration::from_secs(2),
            )
            .await
    });

    match recv_json::<BrokerFrame>(&mut agent_ws).await {
        BrokerFrame::Command {
            request_id,
            command,
        } => {
            assert_eq!(request_id, "cmd-01");
            assert_eq!(command.command, "uname -a");
        }
        other => panic!("expected Command frame, got {other:?}"),
    }
    let expected_reply = CommandReply {
        status: "ok".to_owned(),
        output: "Linux nas01".to_owned(),
        exit_code: Some(0),
    };
    send_json(
        &mut agent_ws,
        &BrokerFrame::Reply {
            request_id: "cmd-01".to_owned(),
            reply: expected_reply.clone(),
        },
    )
    .await;

    let reply = dispatch
        .await
        .expect("join dispatch")
        .expect("command reply");
    assert_eq!(reply, expected_reply);
    assert_eq!(
        recv_json::<HubEvent>(&mut events_ws).await,
        HubEvent::CommandCompleted {
            asset_id: "lab-node-01".to_owned(),
            request_id: "cmd-01".to_owned(),
            reply: CommandOutcome {
                status: expected_reply.status,
                exit_code: expected_reply.exit_code,
            },
        }
    );

    let mut term = server
        .state
        .terminals()
        .open_session("term-01", "lab-node-01", 80, 24)
        .expect("open terminal session");
    send_json(
        &mut agent_ws,
        &BrokerFrame::TerminalChunk {
            session_id: "term-01".to_owned(),
            data: BASE64.encode(b"hello\n"),
        },
    )
    .await;
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(2), term.output_rx.recv())
            .await
            .expect("terminal chunk timeout")
            .expect("terminal event"),
        TerminalEvent::Output {
            data: b"hello\n".to_vec(),
        }
    );

    let _ = agent_ws.close(None).await;
    assert_eq!(
        recv_json::<HubEvent>(&mut events_ws).await,
        HubEvent::AgentDisconnected {
            asset_id: "lab-node-01".to_owned(),
        }
    );
    assert!(server.state.agents().list_connected_agents().is_empty());
}

/// Risk: lagging event consumers disconnecting silently lose subsequent live Hub events.
#[tokio::test]
async fn events_ws_recovers_from_lag_without_disconnecting() {
    let api_tokens = Arc::new(TokenRegistry::default());
    api_tokens.allow("api-tok");
    let agent_tokens = Arc::new(TokenRegistry::default());
    let events = RealtimeEventBus::new(2);
    let agents = Arc::new(AgentBroker::new(Arc::new(events.clone())));
    let terminals = Arc::new(TerminalSessionBroker::default());
    let store = Arc::new(MemoryStore::new());
    let state = WsApiState::new(api_tokens, agent_tokens, agents, terminals, events, store);
    let server = WsTestServer::start(state).await;

    let mut events_ws = server
        .connect("/api/v2/events/ws", Some("Bearer api-tok"))
        .await
        .expect("connect events ws");

    // Publish synchronously without yielding so the capacity-2 ring lags before reading.
    for i in 0..20 {
        server.state.events().publish(HubEvent::AlertChanged {
            asset_id: "lab-node-01".to_owned(),
            active: true,
            acknowledged: false,
            summary: format!("alert-{i}"),
        });
    }

    loop {
        match recv_json::<HubEvent>(&mut events_ws).await {
            HubEvent::AlertChanged { summary, .. } if summary == "alert-19" => break,
            HubEvent::AlertChanged { .. } => continue,
            other => panic!("expected AlertChanged, got {other:?}"),
        }
    }
    let _ = events_ws.close(None).await;
}

/// Risk: missing terminal sessions upgrading or oversized stdin bypassing chunk limits
/// exposes invalid PTY streams or unbounded memory usage.
#[tokio::test]
async fn terminal_ws_returns_404_for_unknown_session_and_streams_io() {
    let store = Arc::new(MemoryStore::new());
    let server = WsTestServer::start(WsApiState::with_tokens(store, "api-tok", "agent-tok")).await;

    let missing = server
        .connect("/api/v2/terminal/unknown/ws", Some("Bearer api-tok"))
        .await
        .expect_err("unknown terminal session");
    assert_http_status(missing, StatusCode::NOT_FOUND, "unknown terminal");

    let mut handle = server
        .state
        .terminals()
        .open_session("term-01", "lab-node-01", 80, 24)
        .expect("open terminal session");
    let mut term_ws = server
        .connect("/api/v2/terminal/term-01/ws", Some("Bearer api-tok"))
        .await
        .expect("connect terminal ws");

    term_ws
        .send(WsMsg::text("ls\n"))
        .await
        .expect("send text stdin");
    assert_eq!(
        handle.input_rx.recv().await.as_deref(),
        Some(b"ls\n".as_slice())
    );
    term_ws
        .send(WsMsg::binary(b"pwd\n".to_vec()))
        .await
        .expect("send binary stdin");
    assert_eq!(
        handle.input_rx.recv().await.as_deref(),
        Some(b"pwd\n".as_slice())
    );

    server
        .state
        .terminals()
        .broadcast_output("term-01", b"README.md\n".to_vec())
        .expect("broadcast stdout");
    assert_eq!(
        recv_json::<TerminalEvent>(&mut term_ws).await,
        TerminalEvent::Output {
            data: b"README.md\n".to_vec(),
        }
    );

    server
        .state
        .terminals()
        .resize("term-01", 120, 40)
        .expect("resize terminal");
    assert_eq!(
        recv_json::<TerminalEvent>(&mut term_ws).await,
        TerminalEvent::Resized {
            cols: 120,
            rows: 40,
        }
    );

    // Oversized input must be rejected with close code 1009 without enqueuing stdin.
    let mut oversized_ws = server
        .connect("/api/v2/terminal/term-01/ws", Some("Bearer api-tok"))
        .await
        .expect("connect second terminal ws");
    oversized_ws
        .send(WsMsg::binary(vec![b'x'; MAX_TERMINAL_CHUNK_BYTES + 1]))
        .await
        .expect("send oversized stdin");
    match tokio::time::timeout(Duration::from_secs(2), oversized_ws.next())
        .await
        .expect("close timeout")
        .expect("oversized stream frame")
        .expect("valid close frame")
    {
        WsMsg::Close(Some(frame)) => assert_eq!(u16::from(frame.code), 1009),
        other => panic!("expected close 1009 for oversized chunk, got {other:?}"),
    }
    assert!(handle.input_rx.try_recv().is_err());

    assert!(server.state.terminals().close_session("term-01", "done"));
    assert_eq!(
        recv_json::<TerminalEvent>(&mut term_ws).await,
        TerminalEvent::Closed {
            reason: "done".to_owned(),
        }
    );
}
