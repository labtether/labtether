//! Remote View through a real Hub: a person on one side, an agent on the other.

use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use http::header::AUTHORIZATION;
use http::{Method, StatusCode};
use labtether_hub_server::TestHub;
use labtether_hub_server::ws_broker::{BrokerFrame, CommandReply};
use serde_json::{Value, json};
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::protocol::CloseFrame;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::tungstenite::{Error, Message};
use tokio_tungstenite::{WebSocketStream, client_async};

use crate::http_calls::call;

const HUB_TOKEN: &str = "hub-api-token";
const PASSWORD: &str = "correct horse 42";
const TICKETS: &str = "/api/v2/remote-view/tickets";
const AUDIT: &str = "/api/v2/audit?limit=5";
/// Longer than the Hub's own wait between two checks.
const WAIT: Duration = Duration::from_secs(8);
/// Version, no password, shared: what an app sends before the first message.
const SIGN_IN: &[u8] = b"RFB 003.008\n\x01\x01";
const PRESS_A: &[u8] = &[4, 1, 0, 0, 0, 0, 0, 0x61];
const ASK: &[u8] = &[3, 1, 0, 0, 0, 0, 0, 9, 0, 9];

type Socket = WebSocketStream<TcpStream>;

async fn open(
    hub: &TestHub,
    path: &str,
    token: &str,
    ticket: Option<&str>,
) -> Result<Socket, StatusCode> {
    let url = format!("ws://{}{path}", hub.addr);
    let mut request = url.into_client_request().expect("request");
    let headers = request.headers_mut();
    let bearer = format!("Bearer {token}").parse().expect("header");
    headers.insert(AUTHORIZATION, bearer);
    if let Some(ticket) = ticket {
        headers.insert("x-labtether-ticket", ticket.parse().expect("header"));
    }
    let stream = TcpStream::connect(hub.addr).await.expect("tcp");
    match client_async(request, stream).await {
        Ok((socket, _)) => Ok(socket),
        Err(Error::Http(answer)) => Err(answer.status()),
        Err(error) => panic!("{error}"),
    }
}

async fn watch(hub: &TestHub, token: &str, ticket: &str) -> Result<Socket, StatusCode> {
    open(hub, "/api/v2/remote-view/ws", token, Some(ticket)).await
}

/// The agent of a device, as far as the Hub sees it.
struct Agent(mpsc::Receiver<BrokerFrame>);

impl Agent {
    fn join(hub: &TestHub, device: &str) -> Self {
        let (outbound, commands) = mpsc::channel(8);
        let agents = hub.state.ws().agents();
        agents
            .register_session(device, "linux", vec!["remote_view".to_owned()], outbound)
            .expect("join");
        Self(commands)
    }

    /// The next screen that the Hub wants: the request, its secret, and for whom it is.
    async fn asked(&mut self) -> (String, String, String) {
        let frame = timeout(WAIT, self.0.recv()).await.expect("in time");
        let Some(BrokerFrame::Command {
            request_id,
            command,
        }) = frame
        else {
            panic!("no command");
        };
        let words = command.command.strip_prefix("sysop.remote_view.open:");
        let (secret, person) = words.and_then(|it| it.split_once(':')).expect("a secret");
        (request_id, secret.to_owned(), person.to_owned())
    }

    fn answer(hub: &TestHub, request: &str, status: &str, output: &str) {
        let reply = CommandReply {
            status: status.to_owned(),
            output: output.to_owned(),
            exit_code: None,
        };
        let agents = hub.state.ws().agents();
        assert!(agents.resolve_reply(request, reply));
    }

    async fn show(&mut self, hub: &TestHub) -> Socket {
        let (request, secret, _) = self.asked().await;
        Self::connect(hub, &request, &secret).await
    }

    /// Shows the screen to `person`: the mode and the name in base64url.
    async fn show_to(&mut self, hub: &TestHub, person: &str) -> Socket {
        let (request, secret, asked_for) = self.asked().await;
        assert_eq!(asked_for, person);
        Self::connect(hub, &request, &secret).await
    }

    async fn connect(hub: &TestHub, request: &str, secret: &str) -> Socket {
        let path = "/api/v2/agents/remote-view/ws";
        let socket = open(hub, path, secret, None).await.expect("agent socket");
        Self::answer(hub, request, "ok", "");
        socket
    }
}

async fn next_bytes(socket: &mut Socket) -> Vec<u8> {
    loop {
        match timeout(WAIT, socket.next()).await.expect("in time") {
            Some(Ok(Message::Binary(bytes))) => return bytes.to_vec(),
            Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
            other => panic!("{other:?}"),
        }
    }
}

/// The sentence with which the Hub closes the socket.
async fn goodbye(socket: &mut Socket) -> String {
    loop {
        match timeout(WAIT, socket.next()).await.expect("in time") {
            Some(Ok(Message::Close(frame))) => return frame.expect("reason").reason.to_string(),
            Some(Ok(_)) => {}
            other => panic!("{other:?}"),
        }
    }
}

async fn send(socket: &mut Socket, bytes: &[u8]) {
    let message = Message::binary(bytes.to_vec());
    socket.send(message).await.expect("send");
}

async fn post(hub: &TestHub, token: &str, path: &str, body: Value) -> Value {
    let (status, answer) = call(hub, token, Method::POST, path, Some(body)).await;
    assert!(status.is_success(), "{path}: {status} {answer}");
    answer
}

fn text(value: &Value, field: &str) -> String {
    value[field].as_str().expect("text").to_owned()
}

/// Adds a person and returns the id and a session.
async fn person(hub: &TestHub, name: &str, role: &str) -> (String, String) {
    let body = json!({"username": name, "role": role, "password": PASSWORD});
    let user = post(hub, HUB_TOKEN, "/api/v2/users", body).await;
    let body = json!({"username": name, "password": PASSWORD});
    let session = post(hub, "", "/api/v2/auth/login", body).await;
    (text(&user, "id"), text(&session, "token"))
}

async fn ticket(hub: &TestHub, token: &str, mode: &str) -> String {
    let body = json!({"asset_id": "nas01", "mode": mode});
    text(&post(hub, token, TICKETS, body).await, "token")
}

/// Risk: a page in a browser cannot open a screen, because it cannot send the header, or the
/// ticket comes back in the answer.
#[tokio::test]
async fn a_page_sends_the_ticket_as_a_protocol() {
    let hub = TestHub::start(HUB_TOKEN, "agent-token").await;
    let _agent = Agent::join(&hub, "nas01");
    let ticket = ticket(&hub, HUB_TOKEN, "view").await;
    let url = format!("ws://{}/api/v2/remote-view/ws", hub.addr);
    let mut request = url.into_client_request().expect("request");
    let headers = request.headers_mut();
    let bearer = format!("Bearer {HUB_TOKEN}").parse().expect("header");
    headers.insert(AUTHORIZATION, bearer);
    let offer = format!("labtether-screen, labtether-ticket.{ticket}");
    let offer = offer.parse().expect("header");
    headers.insert("sec-websocket-protocol", offer);
    let stream = TcpStream::connect(hub.addr).await.expect("tcp");
    let (_socket, answer) = client_async(request, stream).await.expect("a screen");
    let taken = &answer.headers()["sec-websocket-protocol"];
    assert_eq!(taken, "labtether-screen");
}

/// Waits until the audit log has an entry with this action and returns it.
async fn audited(hub: &TestHub, action: &str) -> Value {
    for _ in 0..50 {
        let (_, log) = call(hub, HUB_TOKEN, Method::GET, AUDIT, None).await;
        let entries = log.as_array().expect("entries");
        if let Some(entry) = entries.iter().find(|entry| entry["event_type"] == action) {
            return entry.clone();
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("{action} is not in the audit log");
}

/// Risk: a person who may only watch types on a device, a ticket works twice or for somebody
/// else, or nobody can see afterwards who had a screen open.
#[tokio::test]
async fn a_ticket_opens_one_screen_for_one_person() {
    let hub = TestHub::start(HUB_TOKEN, "agent-token").await;
    let mut agent = Agent::join(&hub, "nas01");
    let (_, alice) = person(&hub, "alice", "operator").await;
    let (_, bob) = person(&hub, "bob", "viewer").await;

    let stolen = ticket(&hub, &alice, "control").await;
    let refused = watch(&hub, &bob, &stolen).await.expect_err("not Bob's");
    assert_eq!(refused, StatusCode::FORBIDDEN);
    for mode in ["control", "view"] {
        let body = json!({"asset_id": "nas01", "mode": mode});
        let (status, _) = call(&hub, &bob, Method::POST, TICKETS, Some(body)).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "a viewer gets no {mode}");
    }

    let once = ticket(&hub, &alice, "control").await;
    let mut screen = watch(&hub, &alice, &once).await.expect("open");
    let mut device = agent.show_to(&hub, "control:YWxpY2U").await;
    let again = watch(&hub, &alice, &once).await.expect_err("used");
    assert_eq!(again, StatusCode::FORBIDDEN);
    send(&mut device, b"RFB 003.008\n").await;
    assert_eq!(next_bytes(&mut screen).await, b"RFB 003.008\n");
    send(&mut screen, SIGN_IN).await;
    assert_eq!(next_bytes(&mut device).await, SIGN_IN);
    send(&mut screen, PRESS_A).await;
    assert_eq!(next_bytes(&mut device).await, PRESS_A);
    let entry = audited(&hub, "remote_view.open").await;
    assert_eq!(entry["actor_id"], "alice");
    assert_eq!(entry["target"], "nas01");
    assert_eq!(entry["summary"], "control");
    screen.close(None).await.expect("leave");
    assert_eq!(goodbye(&mut device).await, "Disconnected.");
    audited(&hub, "remote_view.close").await;

    let watching = ticket(&hub, &alice, "view").await;
    let mut screen = watch(&hub, &alice, &watching).await.expect("open");
    let mut device = agent.show_to(&hub, "view:YWxpY2U").await;
    send(&mut screen, &[SIGN_IN, PRESS_A, ASK].concat()).await;
    assert_eq!(next_bytes(&mut device).await, [SIGN_IN, ASK].concat());
    device.close(None).await.expect("stop");
    let reason = goodbye(&mut screen).await;
    assert_eq!(reason, "The VNC server on the device ended the connection.");
}

/// Risk: a person who was refused at the device reads that something is broken, and tries again.
#[tokio::test]
async fn the_reason_of_the_device_reaches_the_person() {
    let hub = TestHub::start(HUB_TOKEN, "agent-token").await;
    let mut agent = Agent::join(&hub, "nas01");
    let ticket = ticket(&hub, HUB_TOKEN, "view").await;
    let mut screen = watch(&hub, HUB_TOKEN, &ticket).await.expect("open");
    let mut device = agent.show(&hub).await;
    let words = "The person at the device refused.";
    let frame = CloseFrame {
        code: CloseCode::Away,
        reason: words.into(),
    };
    device.close(Some(frame)).await.expect("refuse");
    assert_eq!(goodbye(&mut screen).await, words);
    let entry = audited(&hub, "remote_view.open").await;
    assert_eq!(entry["decision"], "failed");
}

/// Risk: a person goes on controlling a device after an admin took that away.
#[tokio::test]
async fn an_open_screen_ends_with_the_access_of_the_person() {
    let hub = TestHub::start(HUB_TOKEN, "agent-token").await;
    let mut agent = Agent::join(&hub, "nas01");
    let (id, alice) = person(&hub, "alice", "operator").await;
    let key = json!({
        "name": "wall screen",
        "role": "operator",
        "scopes": ["remote-view:read", "remote-view:write"],
    });
    let key = post(&hub, HUB_TOKEN, "/api/v2/api-keys", key).await;

    let mut screens = Vec::new();
    for token in [&alice, &text(&key, "secret")] {
        let ticket = ticket(&hub, token, "control").await;
        let mut screen = watch(&hub, token, &ticket).await.expect("open");
        let mut device = agent.show(&hub).await;
        send(&mut screen, SIGN_IN).await;
        next_bytes(&mut device).await;
        screens.push((screen, device));
    }
    let path = format!("/api/v2/users/{id}/disable");
    post(&hub, HUB_TOKEN, &path, json!({})).await;
    let path = format!("/api/v2/api-keys/{}", text(&key, "id"));
    let (status, _) = call(&hub, HUB_TOKEN, Method::DELETE, &path, None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    // One of them goes on typing and the other does nothing.
    send(&mut screens[0].0, PRESS_A).await;
    for (screen, device) in &mut screens {
        assert_eq!(goodbye(screen).await, "Your access ended.");
        assert_eq!(goodbye(device).await, "Disconnected.");
    }
}

/// Risk: a person sees no reason, or a wrong one, when a device cannot show its screen.
#[tokio::test]
async fn a_device_that_cannot_show_its_screen_says_why() {
    let hub = TestHub::start(HUB_TOKEN, "agent-token").await;
    let body = json!({"asset_id": "nas01", "mode": "view"});
    let (status, answer) = call(&hub, HUB_TOKEN, Method::POST, TICKETS, Some(body)).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(answer["error"], "This device is offline.");

    let mut agent = Agent::join(&hub, "nas01");
    let first = ticket(&hub, HUB_TOKEN, "view").await;
    let mut screen = watch(&hub, HUB_TOKEN, &first).await.expect("open");
    let (request, secret, _) = agent.asked().await;
    let words = "The VNC server on this device does not answer.";
    Agent::answer(&hub, &request, "failed", words);
    assert_eq!(goodbye(&mut screen).await, words);
    let entry = audited(&hub, "remote_view.open").await;
    assert_eq!(entry["decision"], "failed");

    // The secret is of no use any more, and neither is a made-up one.
    let path = "/api/v2/agents/remote-view/ws";
    for secret in [&secret, "made-up"] {
        let refused = open(&hub, path, secret, None).await.expect_err("refused");
        assert_eq!(refused, StatusCode::UNAUTHORIZED);
    }
}

/// Risk: somebody guesses the password of a screen server as fast as the Hub answers, or one
/// person uses up the Hub.
#[tokio::test]
async fn tries_and_open_screens_are_limited() {
    let hub = TestHub::start(HUB_TOKEN, "agent-token").await;
    let mut agent = Agent::join(&hub, "nas01");
    let mut open_screens = Vec::new();
    for _ in 0..4 {
        let ticket = ticket(&hub, HUB_TOKEN, "view").await;
        let screen = watch(&hub, HUB_TOKEN, &ticket).await.expect("open");
        open_screens.push((screen, agent.show(&hub).await));
    }
    let refusal = async || {
        let body = json!({"asset_id": "nas01", "mode": "view"});
        let (status, answer) = call(&hub, HUB_TOKEN, Method::POST, TICKETS, Some(body)).await;
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{answer}");
        text(&answer, "error")
    };
    let four = "You have 4 screens open. Disconnect one of them first.";
    assert_eq!(refusal().await, four);
    let (mut screen, _device) = open_screens.pop().expect("screen");
    screen.close(None).await.expect("leave");
    audited(&hub, "remote_view.open").await;
    for _ in 0..5 {
        ticket(&hub, HUB_TOKEN, "view").await;
    }
    let tries = refusal().await;
    assert!(tries.starts_with("Too many tries."), "{tries}");
}
