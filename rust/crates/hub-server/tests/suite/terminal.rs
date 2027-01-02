//! Shells through a whole Hub, with a stand-in agent on a real socket.

use std::time::Duration;

use data_encoding::BASE64;
use futures_util::{SinkExt, StreamExt};
use http::{Method, StatusCode};
use labtether_hub_server::TestHub;
use labtether_hub_server::ws_broker::{BrokerFrame, MAX_TERMINALS_PER_PERSON};
use labtether_protocol::HeartbeatData;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::{sleep, timeout};
use tokio_tungstenite::tungstenite::Message;

use crate::access_removal::{HUB_TOKEN, Socket, open, operator, post, read_to_close};
use crate::http_calls::call;

const AGENT_TOKEN: &str = "agent-token";
const SESSIONS: &str = "/api/v2/terminal/sessions";
const WAIT: Duration = Duration::from_secs(8);

/// A connected device that starts shells and says what it receives.
struct Agent(Socket);

impl Agent {
    async fn connect(hub: &TestHub, id: &str, offers: &[&str]) -> Self {
        let mut agent = Self(open(hub, AGENT_TOKEN, "/api/v2/agents/ws").await);
        agent
            .say(&BrokerFrame::Register {
                asset_id: id.to_owned(),
                platform: "linux".to_owned(),
                capabilities: offers.iter().map(|word| (*word).to_owned()).collect(),
            })
            .await;
        let data = HeartbeatData {
            name: id.to_owned(),
            status: "online".to_owned(),
            ..HeartbeatData::default()
        };
        agent.say(&BrokerFrame::Heartbeat { data }).await;
        for _ in 0..200 {
            let (_, nodes) = call(hub, HUB_TOKEN, Method::GET, "/api/v2/nodes", None).await;
            if nodes.to_string().contains(id) {
                return agent;
            }
            sleep(Duration::from_millis(20)).await;
        }
        panic!("{id} never showed up");
    }

    async fn say(&mut self, frame: &BrokerFrame) {
        let text = serde_json::to_string(frame).expect("frame");
        self.0.send(Message::text(text)).await.expect("send");
    }

    /// The next frame about a shell.
    async fn hear(&mut self) -> BrokerFrame {
        loop {
            let message = timeout(WAIT, self.0.next()).await.expect("in time");
            let Message::Text(text) = message.expect("open").expect("frame") else {
                continue;
            };
            match serde_json::from_str(text.as_str()).expect("known frame") {
                BrokerFrame::Registered { .. } => {}
                BrokerFrame::Error { message, .. } => panic!("the Hub said: {message}"),
                frame => return frame,
            }
        }
    }

    async fn output(&mut self, session_id: &str, bytes: &[u8]) {
        self.say(&BrokerFrame::TerminalChunk {
            session_id: session_id.to_owned(),
            data: BASE64.encode(bytes),
        })
        .await;
    }

    /// Opens a shell for `token` and returns its id.
    async fn shell(&mut self, hub: &TestHub, token: &str) -> String {
        let body = json!({"asset_id": "nas01", "cols": 100, "rows": 30});
        let asked = call(hub, token, Method::POST, SESSIONS, Some(body));
        let started = async {
            let (session_id, cols, rows) = loop {
                match self.hear().await {
                    BrokerFrame::TerminalStart {
                        session_id,
                        cols,
                        rows,
                        ..
                    } => break (session_id, cols, rows),
                    // For the output of an earlier shell.
                    BrokerFrame::TerminalAck { .. } => {}
                    other => panic!("expected a start, got {other:?}"),
                }
            };
            assert_eq!((cols, rows), (100, 30));
            let started = BrokerFrame::TerminalStarted {
                session_id: session_id.clone(),
            };
            self.say(&started).await;
            session_id
        };
        let ((status, answer), session_id) = tokio::join!(asked, started);
        assert_eq!(status, StatusCode::CREATED, "{answer}");
        assert_eq!(answer["session_id"], json!(session_id));
        session_id
    }
}

fn socket_path(session_id: &str) -> String {
    format!("/api/v2/terminal/{session_id}/ws")
}

/// The status with which the Hub refuses to join a shell. A WebSocket client hides it, so
/// this is a bare handshake.
async fn join_refused(hub: &TestHub, token: &str, session_id: &str) -> StatusCode {
    let mut stream = TcpStream::connect(hub.addr).await.expect("tcp");
    let request = format!(
        "GET {} HTTP/1.1\r\nhost: {}\r\nauthorization: Bearer {token}\r\n\
         connection: upgrade\r\nupgrade: websocket\r\nsec-websocket-version: 13\r\n\
         sec-websocket-key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n", // gitleaks:allow, the sample key of RFC 6455
        socket_path(session_id),
        hub.addr
    );
    stream.write_all(request.as_bytes()).await.expect("ask");
    let mut start = [0_u8; 12];
    stream.read_exact(&mut start).await.expect("answer");
    StatusCode::from_bytes(&start[9..12]).expect("status")
}

async fn read_output(socket: &mut Socket, wanted: usize) -> Vec<u8> {
    let mut bytes = Vec::new();
    while bytes.len() < wanted {
        match timeout(WAIT, socket.next()).await.expect("in time") {
            Some(Ok(Message::Binary(more))) => bytes.extend_from_slice(&more),
            other => panic!("expected output, got {other:?}"),
        }
    }
    bytes
}

async fn audit(hub: &TestHub) -> Vec<Value> {
    let (_, entries) = call(hub, HUB_TOKEN, Method::GET, "/api/v2/audit", None).await;
    entries.as_array().cloned().unwrap_or_default()
}

/// Waits for `count` entries of `action`, newest first.
async fn audited(hub: &TestHub, action: &str, count: usize) -> Vec<Value> {
    for _ in 0..100 {
        let mut entries = audit(hub).await;
        entries.retain(|entry| entry["event_type"] == json!(action));
        if entries.len() >= count {
            return entries;
        }
        sleep(Duration::from_millis(20)).await;
    }
    panic!("no {count} entries of {action}");
}

/// Risk: typing never reaches the device, someone else sees or takes over the shell, or
/// the audit log misses it or keeps what was typed.
#[tokio::test]
async fn a_shell_reaches_the_device_and_belongs_to_one_person() {
    let hub = TestHub::start(HUB_TOKEN, AGENT_TOKEN).await;
    let mut agent = Agent::connect(&hub, "nas01", &["exec", "terminal"]).await;
    let (_, guest) = operator(&hub, "guest").await;
    let (_, other) = operator(&hub, "other").await;
    let shell = agent.shell(&hub, &guest).await;

    for stranger in [other.as_str(), HUB_TOKEN] {
        let status = join_refused(&hub, stranger, &shell).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let (_, list) = call(&hub, stranger, Method::GET, SESSIONS, None).await;
        assert_eq!(list["sessions"], json!([]));
    }
    let (_, list) = call(&hub, &guest, Method::GET, SESSIONS, None).await;
    assert_eq!(list["sessions"][0]["session_id"], json!(shell));

    let mut screen = open(&hub, &guest, &socket_path(&shell)).await;
    let status = join_refused(&hub, &guest, &shell).await;
    assert_eq!(status, StatusCode::CONFLICT, "one window only");

    let typed = b"echo typed-secret\r";
    screen.send(Message::binary(typed.to_vec())).await.unwrap();
    let resize = json!({"action": "resize", "cols": 132, "rows": 50}).to_string();
    screen.send(Message::text(resize)).await.unwrap();
    match agent.hear().await {
        BrokerFrame::TerminalChunk { session_id, data } => {
            assert_eq!(session_id, shell);
            assert_eq!(BASE64.decode(data.as_bytes()).unwrap(), typed);
        }
        other => panic!("expected input, got {other:?}"),
    }
    let resized = BrokerFrame::TerminalResize {
        session_id: shell.clone(),
        cols: 132,
        rows: 50,
    };
    assert_eq!(agent.hear().await, resized);
    // Bytes that are no text arrive as they are.
    agent.output(&shell, b"typed-secret\xff\x1b[0m").await;
    let output = read_output(&mut screen, 17).await;
    assert_eq!(output, b"typed-secret\xff\x1b[0m");

    agent
        .say(&BrokerFrame::TerminalClose {
            session_id: shell.clone(),
            reason: "shell exited".to_owned(),
        })
        .await;
    let (_, texts) = read_to_close(&mut screen).await;
    let ended: Value = serde_json::from_str(&texts[0]).expect("json");
    assert_eq!(
        ended,
        json!({"event": "closed", "reason": "The shell ended."})
    );

    let closed = audited(&hub, "terminal.close", 1).await;
    assert_eq!(closed[0]["summary"], json!("The shell ended."));
    let opened = audited(&hub, "terminal.open", 1).await;
    for entry in [&opened[0], &closed[0]] {
        assert_eq!(entry["actor_id"], json!("guest"));
        assert_eq!(entry["target"], json!("nas01"));
    }
    let log = Value::from(audit(&hub).await).to_string();
    assert!(!log.contains("typed-secret"), "{log}");
}

/// Risk: a shell with the rights of root goes on running after the window closed, the
/// person lost access or the device reconnected.
#[tokio::test]
async fn a_shell_ends_with_its_window_its_access_and_its_agent() {
    let hub = TestHub::start(HUB_TOKEN, AGENT_TOKEN).await;
    let mut agent = Agent::connect(&hub, "nas01", &["terminal"]).await;
    let (guest_id, guest) = operator(&hub, "guest").await;

    let first = agent.shell(&hub, &guest).await;
    let mut screen = open(&hub, &guest, &socket_path(&first)).await;
    screen.close(None).await.expect("close");
    match agent.hear().await {
        BrokerFrame::TerminalClose { session_id, .. } => assert_eq!(session_id, first),
        other => panic!("expected a close, got {other:?}"),
    }

    let second = agent.shell(&hub, &guest).await;
    let mut screen = open(&hub, &guest, &socket_path(&second)).await;
    let path = format!("/api/v2/users/{guest_id}/disable");
    post(&hub, HUB_TOKEN, &path, json!({})).await;
    let _ = screen.send(Message::binary(b"whoami\r".to_vec())).await;
    assert_eq!(read_to_close(&mut screen).await.0, Some(1008));
    // The close comes first: what was typed after the end of access is not passed on.
    match agent.hear().await {
        BrokerFrame::TerminalClose { session_id, .. } => assert_eq!(session_id, second),
        other => panic!("expected a close, got {other:?}"),
    }

    let (_, other) = operator(&hub, "other").await;
    let third = agent.shell(&hub, &other).await;
    let mut screen = open(&hub, &other, &socket_path(&third)).await;
    drop(agent);
    let (_, texts) = read_to_close(&mut screen).await;
    assert!(texts[0].contains("The device disconnected."), "{texts:?}");
    let (_, list) = call(&hub, &other, Method::GET, SESSIONS, None).await;
    assert_eq!(list["sessions"], json!([]));
    let reasons: Vec<Value> = audited(&hub, "terminal.close", 3)
        .await
        .iter()
        .map(|entry| entry["summary"].clone())
        .collect();
    let expected = json!([
        "The device disconnected.",
        "The person's access ended.",
        "Closed in the app."
    ]);
    assert_eq!(Value::from(reasons), expected);
}

/// Risk: somebody who became a viewer goes on typing in the shell they had open.
#[tokio::test]
async fn a_shell_ends_when_its_person_becomes_a_viewer() {
    let hub = TestHub::start(HUB_TOKEN, AGENT_TOKEN).await;
    let mut agent = Agent::connect(&hub, "nas01", &["terminal"]).await;
    let (guest_id, guest) = operator(&hub, "guest").await;
    let shell = agent.shell(&hub, &guest).await;
    let mut screen = open(&hub, &guest, &socket_path(&shell)).await;
    let path = format!("/api/v2/users/{guest_id}/role");
    let body = Some(json!({"role": "viewer"}));
    let (status, _) = call(&hub, HUB_TOKEN, Method::PUT, &path, body).await;
    assert_eq!(status, StatusCode::OK);
    let _ = screen.send(Message::binary(b"whoami\r".to_vec())).await;
    assert_eq!(read_to_close(&mut screen).await.0, Some(1008));
    match agent.hear().await {
        BrokerFrame::TerminalClose { session_id, .. } => assert_eq!(session_id, shell),
        other => panic!("expected a close, got {other:?}"),
    }
}

/// Risk: a viewer gets a shell, a person opens shells without end, or the app cannot say
/// why there is none.
#[tokio::test]
async fn a_shell_that_cannot_be_opened_says_why() {
    let hub = TestHub::start(HUB_TOKEN, AGENT_TOKEN).await;
    let mut agent = Agent::connect(&hub, "nas01", &["terminal"]).await;
    let _plain = Agent::connect(&hub, "nas02", &["exec"]).await;
    drop(Agent::connect(&hub, "nas03", &["terminal"]).await);
    let body = json!({"name": "look", "role": "viewer", "scopes": ["terminal:read"]});
    let key = post(&hub, HUB_TOKEN, "/api/v2/api-keys", body).await;
    let viewer = key["secret"].as_str().expect("secret").to_owned();
    sleep(Duration::from_millis(200)).await;

    let cases = [
        (viewer.as_str(), "nas01", 80, StatusCode::FORBIDDEN, ""),
        (HUB_TOKEN, "nas01", 0, StatusCode::BAD_REQUEST, ""),
        (
            HUB_TOKEN,
            "nas02",
            80,
            StatusCode::CONFLICT,
            "nas02 does not offer a terminal.",
        ),
        (
            HUB_TOKEN,
            "nas03",
            80,
            StatusCode::CONFLICT,
            "nas03 is not connected.",
        ),
        (
            HUB_TOKEN,
            "nas09",
            80,
            StatusCode::NOT_FOUND,
            "The Hub does not know this device.",
        ),
    ];
    for (token, device, cols, wanted, message) in cases {
        let body = json!({"asset_id": device, "cols": cols, "rows": 24});
        let (status, answer) = call(&hub, token, Method::POST, SESSIONS, Some(body)).await;
        assert_eq!(status, wanted, "{device}: {answer}");
        assert!(answer.to_string().contains(message), "{answer}");
    }

    for _ in 0..MAX_TERMINALS_PER_PERSON {
        agent.shell(&hub, HUB_TOKEN).await;
    }
    let body = json!({"asset_id": "nas01", "cols": 80, "rows": 24});
    let (status, answer) = call(&hub, HUB_TOKEN, Method::POST, SESSIONS, Some(body)).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert!(
        answer.to_string().contains("You have 8 open terminals."),
        "{answer}"
    );
}

/// Risk: long output loses bytes, which garbles the screen, or an agent that ignores the
/// limit fills the Hub's memory.
#[tokio::test]
async fn long_output_is_complete_and_a_flood_ends() {
    let hub = TestHub::start(HUB_TOKEN, AGENT_TOKEN).await;
    let mut agent = Agent::connect(&hub, "nas01", &["terminal"]).await;
    let shell = agent.shell(&hub, HUB_TOKEN).await;
    let mut screen = open(&hub, HUB_TOKEN, &socket_path(&shell)).await;

    let total: usize = 2 * 1024 * 1024;
    let window: usize = 256 * 1024;
    let sent: Vec<u8> = (0..total).map(|at| (at / 251 + at) as u8).collect();
    let writer = async {
        let mut on_the_way = 0;
        for chunk in sent.chunks(4096) {
            while on_the_way + chunk.len() > window {
                match agent.hear().await {
                    BrokerFrame::TerminalAck { bytes, .. } => on_the_way -= bytes as usize,
                    other => panic!("expected room, got {other:?}"),
                }
            }
            agent.output(&shell, chunk).await;
            on_the_way += chunk.len();
        }
    };
    let ((), received) = tokio::join!(writer, read_output(&mut screen, total));
    assert!(received == sent, "the output changed on its way");

    // This shell has no window that reads, so nothing leaves the Hub.
    let quiet = agent.shell(&hub, HUB_TOKEN).await;
    for _ in 0..=window / 4096 {
        agent.output(&quiet, &[b'x'; 4096]).await;
    }
    loop {
        match agent.hear().await {
            BrokerFrame::TerminalClose { session_id, .. } => {
                assert_eq!(session_id, quiet);
                break;
            }
            BrokerFrame::TerminalAck { .. } => {}
            other => panic!("expected a close, got {other:?}"),
        }
    }
}
