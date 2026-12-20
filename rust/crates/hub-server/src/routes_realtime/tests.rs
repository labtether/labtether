//! Loopback HTTP integration tests for the real-time API sub-router.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use http::StatusCode;
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::sync::{mpsc, oneshot};

use crate::ws_broker::{AgentSessionInfo, BrokerFrame, CommandReply, RemoteViewProtocol};

use super::{
    DEFAULT_COMMAND_TIMEOUT_SECS, IssueRemoteViewTicketResponse, RealtimeApiState,
    RedeemRemoteViewTicketResponse, TERMINAL_STATUS_OK, TerminalSessionsResponse, realtime_router,
};

struct RealtimeTestServer {
    addr: SocketAddr,
    state: RealtimeApiState,
    shutdown: Option<oneshot::Sender<()>>,
}

impl RealtimeTestServer {
    async fn start(state: RealtimeApiState) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind loopback port");
        let addr = listener.local_addr().expect("local addr");
        let app = realtime_router(state.clone());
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

    async fn send(
        &self,
        method: &str,
        path: &str,
        auth_header: Option<&str>,
        body: Option<&[u8]>,
    ) -> (u16, String, Vec<u8>) {
        let addr = self.addr;
        let method = method.to_owned();
        let path = path.to_owned();
        let auth_header = auth_header.map(str::to_owned);
        let body = body.map(<[u8]>::to_vec);
        tokio::task::spawn_blocking(move || {
            raw_http_call(
                addr,
                &method,
                &path,
                auth_header.as_deref(),
                body.as_deref(),
            )
        })
        .await
        .expect("join blocking http request")
    }
}

impl Drop for RealtimeTestServer {
    fn drop(&mut self) {
        if let Some(tx) = self.shutdown.take() {
            let _ = tx.send(());
        }
    }
}

fn raw_http_call(
    addr: SocketAddr,
    method: &str,
    path: &str,
    auth_header: Option<&str>,
    body: Option<&[u8]>,
) -> (u16, String, Vec<u8>) {
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(5)).expect("connect");
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .expect("read timeout");
    stream
        .set_write_timeout(Some(Duration::from_secs(5)))
        .expect("write timeout");

    let payload = body.unwrap_or(&[]);
    let mut req = format!("{method} {path} HTTP/1.0\r\nHost: 127.0.0.1\r\nConnection: close\r\n");
    if let Some(auth) = auth_header {
        req.push_str(&format!("Authorization: {auth}\r\n"));
    }
    if body.is_some() {
        req.push_str(&format!(
            "Content-Type: application/json\r\nContent-Length: {}\r\n",
            payload.len()
        ));
    }
    req.push_str("\r\n");

    stream
        .write_all(req.as_bytes())
        .expect("write request head");
    if !payload.is_empty() {
        stream.write_all(payload).expect("write request body");
    }
    stream.flush().expect("flush request");

    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).expect("read response");
    let split = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .expect("http header terminator");
    let head = String::from_utf8_lossy(&raw[..split]).into_owned();
    let status = head
        .lines()
        .next()
        .and_then(|line| line.split_ascii_whitespace().nth(1))
        .and_then(|code| code.parse::<u16>().ok())
        .expect("parse http status");
    (status, head, raw[split + 4..].to_vec())
}

fn encode_json(value: &Value) -> Vec<u8> {
    serde_json::to_vec(value).expect("encode json request")
}

fn unix_now_secs() -> i64 {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0);
    i64::try_from(secs).unwrap_or(i64::MAX)
}

/// Risk: any real-time endpoint bypassing bearer auth allows unauthorized command
/// execution, remote-view ticket minting, or session enumeration.
#[tokio::test]
async fn all_realtime_endpoints_require_valid_bearer_token() {
    let server = RealtimeTestServer::start(RealtimeApiState::with_token("api-secret")).await;
    let endpoints = [
        ("GET", "/api/v2/agents/connected"),
        ("POST", "/api/v2/agents/node-01/command"),
        ("POST", "/api/v2/remote-view/tickets"),
        ("POST", "/api/v2/remote-view/tickets/redeem"),
        ("GET", "/api/v2/terminal/sessions"),
    ];

    for (method, path) in endpoints {
        let (missing, _, _) = server.send(method, path, None, Some(b"{not-json")).await;
        assert_eq!(
            missing,
            StatusCode::UNAUTHORIZED.as_u16(),
            "{method} {path}"
        );
        for bad_auth in ["Bearer ", "Bearer wrong", "Basic dXNlcjpwYXNz"] {
            let (status, _, _) = server.send(method, path, Some(bad_auth), None).await;
            assert_eq!(
                status,
                StatusCode::UNAUTHORIZED.as_u16(),
                "{method} {path} auth={bad_auth:?}"
            );
        }
    }

    server.state.revoke_token("api-secret");
    let (revoked, _, _) = server
        .send(
            "GET",
            "/api/v2/agents/connected",
            Some("Bearer api-secret"),
            None,
        )
        .await;
    assert_eq!(revoked, StatusCode::UNAUTHORIZED.as_u16());
}

/// Risk: stale or missing agent session listings hide connected hosts, and
/// fabricated terminal counts misrepresent an unreadable broker.
#[tokio::test]
async fn connected_agents_and_terminal_sessions_endpoints() {
    let server = RealtimeTestServer::start(RealtimeApiState::with_token("api-token")).await;
    let auth = Some("Bearer api-token");

    let (status, _, body) = server
        .send("GET", "/api/v2/agents/connected", auth, None)
        .await;
    assert_eq!(status, StatusCode::OK.as_u16());
    let empty: Vec<AgentSessionInfo> = serde_json::from_slice(&body).expect("decode empty");
    assert!(empty.is_empty());

    let (tx2, _rx2) = mpsc::channel(8);
    let (tx1, _rx1) = mpsc::channel(8);
    let s2 = server
        .state
        .agents()
        .register_session("Node-02", "macos", vec!["terminal".to_owned()], tx2)
        .expect("register node-02");
    let s1 = server
        .state
        .agents()
        .register_session("Node-01", "linux", vec!["files".to_owned()], tx1)
        .expect("register node-01");

    let (status, _, body) = server
        .send("GET", "/api/v2/agents/connected", auth, None)
        .await;
    assert_eq!(status, StatusCode::OK.as_u16());
    let listed: Vec<AgentSessionInfo> = serde_json::from_slice(&body).expect("decode listed");
    assert_eq!(listed, vec![s1, s2.clone()]);

    assert!(server.state.agents().unregister_session("node-01"));
    let (status, _, body) = server
        .send("GET", "/api/v2/agents/connected", auth, None)
        .await;
    assert_eq!(status, StatusCode::OK.as_u16());
    let after: Vec<AgentSessionInfo> = serde_json::from_slice(&body).expect("decode after");
    assert_eq!(after, vec![s2]);

    let _handle = server
        .state
        .terminals()
        .open_session("term-01", "node-02", 120, 40)
        .expect("open terminal session");
    let (status, _, body) = server
        .send("GET", "/api/v2/terminal/sessions", auth, None)
        .await;
    assert_eq!(status, StatusCode::OK.as_u16());
    let term: TerminalSessionsResponse = serde_json::from_slice(&body).expect("decode terminal");
    assert_eq!(term.status, TERMINAL_STATUS_OK);
    assert_eq!(term.active_count, Some(1));
    assert_eq!(term.sessions.len(), 1);
    assert_eq!(term.sessions[0].session_id, "term-01");
    assert_eq!(term.sessions[0].asset_id, "node-02");
    assert_eq!((term.sessions[0].cols, term.sessions[0].rows), (120, 40));

    assert!(server.state.terminals().close_session("term-01", "done"));
    let (status, _, body) = server
        .send("GET", "/api/v2/terminal/sessions", auth, None)
        .await;
    assert_eq!(status, StatusCode::OK.as_u16());
    let after_term: TerminalSessionsResponse =
        serde_json::from_slice(&body).expect("decode closed terminal");
    assert_eq!(after_term.active_count, Some(0));
    assert!(after_term.sessions.is_empty());
}

/// Risk: command dispatch misclassifying disconnected hosts or stalled replies
/// causes callers to retry blindly or hang past the requested timeout.
#[tokio::test]
async fn command_dispatch_returns_reply_404_when_disconnected_and_504_on_timeout() {
    let server = RealtimeTestServer::start(RealtimeApiState::with_token("api-token")).await;
    let auth = Some("Bearer api-token");

    for bad_body in [
        json!({"command": "   "}),
        json!({"command": "uname", "timeout": -1}),
        json!({"command": "uname", "timeout": 31}),
    ] {
        let req = encode_json(&bad_body);
        let (status, _, _) = server
            .send("POST", "/api/v2/agents/node-01/command", auth, Some(&req))
            .await;
        assert_eq!(status, StatusCode::BAD_REQUEST.as_u16(), "body={bad_body}");
    }

    let ok_req = encode_json(&json!({"command": "uname -a"}));
    let (status, _, _) = server
        .send(
            "POST",
            "/api/v2/agents/node-01/command",
            auth,
            Some(&ok_req),
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND.as_u16());

    let (tx, mut rx) = mpsc::channel(8);
    server
        .state
        .agents()
        .register_session("Node-01", "linux", vec!["terminal".to_owned()], tx)
        .expect("register node-01");

    let agents = Arc::clone(server.state.agents());
    let responder = tokio::spawn(async move {
        if let Some(BrokerFrame::Command {
            request_id,
            command,
        }) = rx.recv().await
        {
            assert_eq!(command.command, "uname -a");
            assert_eq!(command.timeout, DEFAULT_COMMAND_TIMEOUT_SECS as i64);
            agents.resolve_reply(
                &request_id,
                CommandReply {
                    status: "ok".to_owned(),
                    output: "Linux node-01\n".to_owned(),
                    exit_code: Some(0),
                },
            );
        }
        // Leave the second command unanswered to verify 504 timeout handling.
        let _ignored = rx.recv().await;
        // Unregister on the third command to verify 404 mid-flight disconnect.
        if let Some(BrokerFrame::Command { .. }) = rx.recv().await {
            agents.unregister_session("node-01");
        }
    });

    let (status, _, body) = server
        .send(
            "POST",
            "/api/v2/agents/node-01/command",
            auth,
            Some(&ok_req),
        )
        .await;
    assert_eq!(status, StatusCode::OK.as_u16());
    let reply: CommandReply = serde_json::from_slice(&body).expect("decode reply");
    assert_eq!(
        reply,
        CommandReply {
            status: "ok".to_owned(),
            output: "Linux node-01\n".to_owned(),
            exit_code: Some(0),
        }
    );

    let timeout_req = encode_json(&json!({"command": "sleep 5", "timeout": 1}));
    let (status, _, _) = server
        .send(
            "POST",
            "/api/v2/agents/node-01/command",
            auth,
            Some(&timeout_req),
        )
        .await;
    assert_eq!(status, StatusCode::GATEWAY_TIMEOUT.as_u16());

    let disconnect_req = encode_json(&json!({"command": "uptime", "timeout": 5}));
    let (status, _, _) = server
        .send(
            "POST",
            "/api/v2/agents/node-01/command",
            auth,
            Some(&disconnect_req),
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND.as_u16());

    responder.await.expect("join responder");
}

/// Risk: reusable, non-expiring, or malformed remote-view tickets allow
/// unauthorized or replayed VNC, RDP, or SPICE access.
#[tokio::test]
async fn remote_view_ticket_issue_redeem_and_replay_rejection() {
    let server = RealtimeTestServer::start(RealtimeApiState::with_token("api-token")).await;
    let auth = Some("Bearer api-token");

    for bad_body in [
        json!({"asset_id": "", "protocol": "rdp", "target_port": 3389}),
        json!({"asset_id": "node-01", "protocol": "rdp", "target_port": 0}),
        json!({"asset_id": "node-01", "protocol": "vnc", "target_port": 5900, "ttl_seconds": 0}),
        json!({"asset_id": "node-01", "protocol": "spice", "target_port": 5900, "ttl_seconds": 301}),
        json!({"asset_id": "node-01", "protocol": "ssh", "target_port": 22}),
    ] {
        let req = encode_json(&bad_body);
        let (status, _, _) = server
            .send("POST", "/api/v2/remote-view/tickets", auth, Some(&req))
            .await;
        assert_eq!(status, StatusCode::BAD_REQUEST.as_u16(), "body={bad_body}");
    }

    let before = unix_now_secs();
    let issue_req = encode_json(&json!({
        "asset_id": "Node-01",
        "protocol": "rdp",
        "target_port": 3389,
        "issued_for": "viewer-01",
        "ttl_seconds": 60
    }));
    let (status, head, body) = server
        .send(
            "POST",
            "/api/v2/remote-view/tickets",
            auth,
            Some(&issue_req),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED.as_u16());
    assert!(
        head.to_ascii_lowercase()
            .contains("cache-control: no-store")
    );
    let issued: IssueRemoteViewTicketResponse =
        serde_json::from_slice(&body).expect("decode issued ticket");
    assert!(!issued.token.is_empty());
    assert_eq!(issued.asset_id, "node-01");
    assert_eq!(issued.protocol, RemoteViewProtocol::Rdp);
    assert_eq!(issued.target_port, 3389);
    assert!(issued.expires_unix >= before + 59);
    assert!(!format!("{issued:?}").contains(&issued.token));

    let redeem_req = encode_json(&json!({"token": issued.token}));
    let (status, head, body) = server
        .send(
            "POST",
            "/api/v2/remote-view/tickets/redeem",
            auth,
            Some(&redeem_req),
        )
        .await;
    assert_eq!(status, StatusCode::OK.as_u16());
    assert!(
        head.to_ascii_lowercase()
            .contains("cache-control: no-store")
    );
    let redeemed: RedeemRemoteViewTicketResponse =
        serde_json::from_slice(&body).expect("decode redeemed ticket");
    assert_eq!(redeemed.asset_id, "node-01");
    assert_eq!(redeemed.protocol, RemoteViewProtocol::Rdp);
    assert_eq!(redeemed.target_port, 3389);
    assert_eq!(redeemed.issued_for, "viewer-01");
    assert!(redeemed.expires_unix >= before + 59);

    let (replay_status, _, _) = server
        .send(
            "POST",
            "/api/v2/remote-view/tickets/redeem",
            auth,
            Some(&redeem_req),
        )
        .await;
    assert_eq!(replay_status, StatusCode::NOT_FOUND.as_u16());

    let unknown_req = encode_json(&json!({"token": "does-not-exist"}));
    let (unknown_status, _, _) = server
        .send(
            "POST",
            "/api/v2/remote-view/tickets/redeem",
            auth,
            Some(&unknown_req),
        )
        .await;
    assert_eq!(unknown_status, StatusCode::NOT_FOUND.as_u16());

    let short = server
        .state
        .tickets()
        .issue(
            "node-01",
            RemoteViewProtocol::Vnc,
            5900,
            "viewer-01",
            Duration::from_millis(20),
        )
        .expect("issue short-lived ticket");
    tokio::time::sleep(Duration::from_millis(35)).await;
    let expired_req = encode_json(&json!({"token": short.token}));
    let (expired_status, _, _) = server
        .send(
            "POST",
            "/api/v2/remote-view/tickets/redeem",
            auth,
            Some(&expired_req),
        )
        .await;
    assert_eq!(expired_status, StatusCode::NOT_FOUND.as_u16());
}
