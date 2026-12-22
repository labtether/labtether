//! Real loopback TCP + WebSocket round-trip tests for `ws_broker`.

use std::sync::Arc;
use std::time::Duration;

use data_encoding::BASE64;
use futures_util::{SinkExt, StreamExt};
use labtether_hub_server::ws_broker::{
    AgentBroker, BrokerError, BrokerFrame, CommandOutcome, CommandReply, HubEvent,
    RealtimeEventBus, RemoteViewProtocol, RemoteViewTicketStore, TerminalEvent,
    TerminalSessionBroker, accept_agent_websocket,
};
use labtether_protocol::{CommandRequestData, HeartbeatData};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::broadcast;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message as WsMessage;

type ClientSocket = WebSocketStream<TcpStream>;

async fn spawn_broker_listener(
    agents: Arc<AgentBroker>,
    terminals: Arc<TerminalSessionBroker>,
) -> std::net::SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind ephemeral loopback port");
    let addr = listener.local_addr().expect("listener local addr");
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let agents = Arc::clone(&agents);
            let terminals = Arc::clone(&terminals);
            tokio::spawn(async move {
                let _ = accept_agent_websocket(stream, agents, terminals).await;
            });
        }
    });
    addr
}

async fn connect_agent(addr: std::net::SocketAddr) -> ClientSocket {
    let stream = TcpStream::connect(addr)
        .await
        .expect("connect to loopback broker");
    let url = format!("ws://{addr}/ws/agent");
    let (socket, _) = tokio_tungstenite::client_async(url, stream)
        .await
        .expect("WebSocket handshake succeeds");
    socket
}

async fn send_frame(socket: &mut ClientSocket, frame: &BrokerFrame) {
    let text = serde_json::to_string(frame).expect("serialize frame");
    socket
        .send(WsMessage::text(text))
        .await
        .expect("send WebSocket frame");
}

async fn recv_frame(socket: &mut ClientSocket) -> BrokerFrame {
    let raw = tokio::time::timeout(Duration::from_secs(2), socket.next())
        .await
        .expect("frame timeout")
        .expect("socket still open")
        .expect("valid WebSocket message");
    match raw {
        WsMessage::Text(text) => {
            serde_json::from_str(text.as_str()).expect("valid BrokerFrame JSON")
        }
        other => panic!("expected text BrokerFrame, got {other:?}"),
    }
}

async fn next_event(rx: &mut broadcast::Receiver<HubEvent>) -> HubEvent {
    tokio::time::timeout(Duration::from_secs(2), rx.recv())
        .await
        .expect("event timeout")
        .expect("event received without lag")
}

/// Risk: registration, heartbeat asset binding, correlated command dispatch/reply,
/// terminal output ownership, and real-time event fan-out regress on real sockets.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn websocket_agent_registration_command_reply_terminal_and_events() {
    let events = Arc::new(RealtimeEventBus::default());
    let mut event_rx = events.subscribe();
    let agents = Arc::new(AgentBroker::new(Arc::clone(&events)));
    let terminals = Arc::new(TerminalSessionBroker::default());
    let addr = spawn_broker_listener(Arc::clone(&agents), Arc::clone(&terminals)).await;

    let mut client = connect_agent(addr).await;
    send_frame(
        &mut client,
        &BrokerFrame::Register {
            asset_id: "Lab-Node-01".to_owned(),
            platform: "linux".to_owned(),
            capabilities: vec!["terminal".to_owned(), "files".to_owned()],
        },
    )
    .await;

    let session_id = match recv_frame(&mut client).await {
        BrokerFrame::Registered {
            asset_id,
            session_id,
        } => {
            assert_eq!(asset_id, "lab-node-01");
            assert!(session_id > 0);
            session_id
        }
        other => panic!("expected Registered ack, got {other:?}"),
    };

    let connected = agents.list_connected_agents();
    assert_eq!(connected.len(), 1);
    assert_eq!(connected[0].asset_id, "lab-node-01");
    assert_eq!(connected[0].session_id, session_id);
    assert_eq!(connected[0].platform, "linux");
    assert_eq!(
        next_event(&mut event_rx).await,
        HubEvent::AgentConnected {
            asset_id: "lab-node-01".to_owned(),
            platform: "linux".to_owned(),
            capabilities: vec!["terminal".to_owned(), "files".to_owned()],
        }
    );

    // Heartbeat carrying a spoofed asset ID must be bound to the registered session ID.
    let heartbeat = HeartbeatData {
        asset_id: "spoofed-node".to_owned(),
        name: "nas01".to_owned(),
        status: "online".to_owned(),
        platform: "linux".to_owned(),
        ..HeartbeatData::default()
    };
    send_frame(&mut client, &BrokerFrame::Heartbeat { data: heartbeat }).await;
    match next_event(&mut event_rx).await {
        HubEvent::HeartbeatReceived {
            asset_id,
            heartbeat,
        } => {
            assert_eq!(asset_id, "lab-node-01");
            assert_eq!(heartbeat.asset_id, "lab-node-01");
            assert_eq!(heartbeat.name, "nas01");
        }
        other => panic!("expected HeartbeatReceived, got {other:?}"),
    }

    let dispatch_agents = Arc::clone(&agents);
    let dispatch_task = tokio::spawn(async move {
        dispatch_agents
            .dispatch_command(
                "Lab-Node-01",
                CommandRequestData {
                    job_id: "job-1".to_owned(),
                    session_id: "sess-1".to_owned(),
                    command_id: "cmd-1".to_owned(),
                    command: "uname -a".to_owned(),
                    timeout: 5,
                },
                Duration::from_secs(2),
            )
            .await
    });

    let request_id = match recv_frame(&mut client).await {
        BrokerFrame::Command {
            request_id,
            command,
        } => {
            assert_eq!(request_id, "cmd-1");
            assert_eq!(command.command, "uname -a");
            request_id
        }
        other => panic!("expected Command frame, got {other:?}"),
    };

    let expected_reply = CommandReply {
        status: "completed".to_owned(),
        output: "Linux nas01".to_owned(),
        exit_code: Some(0),
    };
    send_frame(
        &mut client,
        &BrokerFrame::Reply {
            request_id: request_id.clone(),
            reply: expected_reply.clone(),
        },
    )
    .await;

    let reply = dispatch_task
        .await
        .expect("dispatch task joined")
        .expect("command reply correlated");
    assert_eq!(reply, expected_reply);
    assert_eq!(
        next_event(&mut event_rx).await,
        HubEvent::CommandCompleted {
            asset_id: "lab-node-01".to_owned(),
            request_id,
            reply: CommandOutcome {
                status: expected_reply.status,
                exit_code: expected_reply.exit_code,
            },
        }
    );

    // Terminal chunk round-trip over the live socket and bounded session channels.
    let mut term = terminals
        .open_session("term-1", "lab-node-01", 80, 24)
        .expect("open terminal session");
    terminals
        .send_input("term-1", b"ls\n".to_vec())
        .expect("enqueue stdin");
    assert_eq!(
        term.input_rx.recv().await.as_deref(),
        Some(b"ls\n".as_slice())
    );
    assert_eq!(
        terminals
            .resize("term-1", 120, 40)
            .expect("resize terminal"),
        labtether_hub_server::ws_broker::TerminalSize {
            cols: 120,
            rows: 40
        }
    );
    assert_eq!(
        term.output_rx.recv().await.expect("resize event"),
        TerminalEvent::Resized {
            cols: 120,
            rows: 40,
        }
    );
    send_frame(
        &mut client,
        &BrokerFrame::TerminalChunk {
            session_id: "term-1".to_owned(),
            data: BASE64.encode(b"README.md\n"),
        },
    )
    .await;
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(2), term.output_rx.recv())
            .await
            .expect("terminal chunk timeout")
            .expect("terminal output event"),
        TerminalEvent::Output {
            data: b"README.md\n".to_vec(),
        }
    );
    assert!(terminals.close_session("term-1", "done"));
    assert_eq!(
        term.output_rx.recv().await.expect("close event"),
        TerminalEvent::Closed {
            reason: "done".to_owned(),
        }
    );

    let _ = client.close(None).await;
    assert_eq!(
        next_event(&mut event_rx).await,
        HubEvent::AgentDisconnected {
            asset_id: "lab-node-01".to_owned(),
        }
    );
    assert!(agents.list_connected_agents().is_empty());
}

/// Risk: an unresponsive agent leaks pending waiters or allows late replies to succeed.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unresponsive_agent_times_out_and_clears_pending_waiter() {
    let agents = Arc::new(AgentBroker::default());
    let terminals = Arc::new(TerminalSessionBroker::default());
    let addr = spawn_broker_listener(Arc::clone(&agents), terminals).await;

    let mut client = connect_agent(addr).await;
    send_frame(
        &mut client,
        &BrokerFrame::Register {
            asset_id: "silent-node".to_owned(),
            platform: "linux".to_owned(),
            capabilities: Vec::new(),
        },
    )
    .await;
    assert!(matches!(
        recv_frame(&mut client).await,
        BrokerFrame::Registered { .. }
    ));

    let err = agents
        .dispatch_command(
            "silent-node",
            CommandRequestData {
                command_id: "cmd-timeout".to_owned(),
                command: "sleep 30".to_owned(),
                timeout: 30,
                ..CommandRequestData::default()
            },
            Duration::from_millis(60),
        )
        .await
        .expect_err("command must time out");
    assert_eq!(
        err,
        BrokerError::CommandTimeout {
            asset_id: "silent-node".to_owned(),
            request_id: "cmd-timeout".to_owned(),
        }
    );
    assert!(!agents.resolve_reply(
        "cmd-timeout",
        CommandReply {
            status: "completed".to_owned(),
            output: "too late".to_owned(),
            exit_code: Some(0),
        },
    ));
}

/// Risk: a stale reconnecting socket tears down a newer session or spoofs its reply.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stale_session_cannot_unregister_or_reply_for_replacement_socket() {
    let agents = Arc::new(AgentBroker::default());
    let terminals = Arc::new(TerminalSessionBroker::default());
    let addr = spawn_broker_listener(Arc::clone(&agents), terminals).await;

    let mut first = connect_agent(addr).await;
    send_frame(
        &mut first,
        &BrokerFrame::Register {
            asset_id: "node-replace".to_owned(),
            platform: "linux".to_owned(),
            capabilities: Vec::new(),
        },
    )
    .await;
    let first_id = match recv_frame(&mut first).await {
        BrokerFrame::Registered { session_id, .. } => session_id,
        other => panic!("expected first Registered, got {other:?}"),
    };

    let mut second = connect_agent(addr).await;
    send_frame(
        &mut second,
        &BrokerFrame::Register {
            asset_id: "node-replace".to_owned(),
            platform: "linux".to_owned(),
            capabilities: Vec::new(),
        },
    )
    .await;
    let second_id = match recv_frame(&mut second).await {
        BrokerFrame::Registered { session_id, .. } => session_id,
        other => panic!("expected second Registered, got {other:?}"),
    };
    assert_ne!(first_id, second_id);

    let _ = first.close(None).await;
    tokio::time::sleep(Duration::from_millis(40)).await;
    let live = agents.list_connected_agents();
    assert_eq!(live.len(), 1);
    assert_eq!(live[0].session_id, second_id);

    let dispatch_agents = Arc::clone(&agents);
    let dispatch = tokio::spawn(async move {
        dispatch_agents
            .dispatch_command(
                "node-replace",
                CommandRequestData {
                    command_id: "cmd-new".to_owned(),
                    command: "id".to_owned(),
                    timeout: 5,
                    ..CommandRequestData::default()
                },
                Duration::from_secs(2),
            )
            .await
    });

    let _ = recv_frame(&mut second).await;
    send_frame(
        &mut second,
        &BrokerFrame::Reply {
            request_id: "cmd-new".to_owned(),
            reply: CommandReply {
                status: "completed".to_owned(),
                output: "uid=0".to_owned(),
                exit_code: Some(0),
            },
        },
    )
    .await;
    let reply = dispatch
        .await
        .unwrap()
        .expect("replacement session replies");
    assert_eq!(reply.output, "uid=0");
}

/// Risk: remote-view tickets can be replayed, forged, or redeemed after expiry.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn remote_view_ticket_is_single_use_and_strictly_expiring() {
    let store = RemoteViewTicketStore::default();
    let issued = store
        .issue(
            "Host-01",
            RemoteViewProtocol::Vnc,
            5900,
            "viewer-1",
            Duration::from_secs(5),
        )
        .expect("issue ticket");
    assert!(!issued.token.is_empty());
    assert!(format!("{issued:?}").contains("[REDACTED]"));
    assert_eq!(store.active_count(), 1);

    let redeemed = store.redeem(&issued.token).expect("first redeem succeeds");
    assert_eq!(redeemed.asset_id, "host-01");
    assert_eq!(redeemed.protocol, RemoteViewProtocol::Vnc);
    assert_eq!(redeemed.target_port, 5900);
    assert_eq!(redeemed.issued_for, "viewer-1");
    assert_eq!(store.active_count(), 0);

    // Replay must be rejected immediately.
    assert_eq!(
        store.redeem(&issued.token).unwrap_err(),
        BrokerError::InvalidOrExpiredTicket
    );
    assert_eq!(
        store.redeem("forged-token").unwrap_err(),
        BrokerError::InvalidOrExpiredTicket
    );

    let short = store
        .issue(
            "host-01",
            RemoteViewProtocol::Rdp,
            3389,
            "viewer-2",
            Duration::from_millis(40),
        )
        .expect("issue short-lived ticket");
    tokio::time::sleep(Duration::from_millis(65)).await;
    assert_eq!(
        store.redeem(&short.token).unwrap_err(),
        BrokerError::InvalidOrExpiredTicket
    );
    assert_eq!(store.active_count(), 0);
}
