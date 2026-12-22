//! Open WebSockets end when the person or key behind them loses access.

use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use http::header::AUTHORIZATION;
use http::{Method, StatusCode};
use labtether_hub_server::TestHub;
use labtether_hub_server::ws_broker::HubEvent;
use serde_json::{Value, json};
use tokio::net::TcpStream;
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::{WebSocketStream, client_async};

use crate::http_calls::call;

const HUB_TOKEN: &str = "hub-api-token";
const PASSWORD: &str = "correct horse 42";
const EVENTS: &str = "/api/v2/events/ws";
/// Longer than the Hub's own wait between two checks.
pub const CLOSE_WAIT: Duration = Duration::from_secs(8);

pub type Socket = WebSocketStream<TcpStream>;

pub async fn open(hub: &TestHub, token: &str, path: &str) -> Socket {
    let url = format!("ws://{}{path}", hub.addr);
    let mut request = url.into_client_request().expect("request");
    let bearer = format!("Bearer {token}").parse().expect("header");
    request.headers_mut().insert(AUTHORIZATION, bearer);
    let stream = TcpStream::connect(hub.addr).await.expect("tcp");
    client_async(request, stream).await.expect("upgrade").0
}

/// Reads until the Hub closes the socket and returns the code and any text before it.
pub async fn read_to_close(socket: &mut Socket) -> (Option<u16>, Vec<String>) {
    let mut texts = Vec::new();
    loop {
        match timeout(CLOSE_WAIT, socket.next()).await.expect("closed") {
            Some(Ok(Message::Text(text))) => texts.push(text.to_string()),
            Some(Ok(Message::Close(frame))) => {
                return (frame.map(|frame| u16::from(frame.code)), texts);
            }
            Some(Ok(_)) => {}
            Some(Err(_)) | None => return (None, texts),
        }
    }
}

async fn post(hub: &TestHub, token: &str, path: &str, body: Value) -> Value {
    let (status, answer) = call(hub, token, Method::POST, path, Some(body)).await;
    assert!(status.is_success(), "{path}: {status} {answer}");
    answer
}

fn text<'a>(value: &'a Value, field: &str) -> &'a str {
    value[field].as_str().expect("text")
}

/// Adds an operator and returns the id and a session.
async fn operator(hub: &TestHub, name: &str) -> (String, String) {
    let body = json!({"username": name, "role": "operator", "password": PASSWORD});
    let user = post(hub, HUB_TOKEN, "/api/v2/users", body).await;
    let body = json!({"username": name, "password": PASSWORD});
    let session = post(hub, "", "/api/v2/auth/login", body).await;
    let id = text(&user, "id").to_owned();
    (id, text(&session, "token").to_owned())
}

/// Risk: a disabled person, a deleted key or a signed-out app keeps reading events and
/// typing into a terminal, because access was checked only when the socket opened.
#[tokio::test]
async fn open_sockets_end_with_the_access_of_their_caller() {
    let hub = TestHub::start(HUB_TOKEN, "agent-token").await;
    let (disabled_id, disabled) = operator(&hub, "guest").await;
    let (_, signed_out) = operator(&hub, "other").await;
    let (_, stays) = operator(&hub, "third").await;
    let body = json!({"name": "script", "role": "operator", "scopes": ["events:read"]});
    let key = post(&hub, HUB_TOKEN, "/api/v2/api-keys", body).await;

    let terminals = hub.state.ws().terminals();
    let handle = terminals.open_session("term-1", "nas01", 80, 24);
    let mut input = handle.expect("terminal").input_rx;
    let mut terminal = open(&hub, &disabled, "/api/v2/terminal/term-1/ws").await;
    terminal.send(Message::text("ls\n")).await.expect("type");
    let typed = timeout(CLOSE_WAIT, input.recv()).await.expect("in time");
    assert_eq!(typed.as_deref(), Some(b"ls\n".as_slice()));

    let mut ending = Vec::new();
    for token in [&disabled, &signed_out, text(&key, "secret")] {
        ending.push(open(&hub, token, EVENTS).await);
    }
    let mut kept = open(&hub, &stays, EVENTS).await;

    let path = format!("/api/v2/users/{disabled_id}/disable");
    post(&hub, HUB_TOKEN, &path, json!({})).await;
    post(&hub, &signed_out, "/api/v2/auth/logout", json!({})).await;
    let path = format!("/api/v2/api-keys/{}", text(&key, "id"));
    let (status, _) = call(&hub, HUB_TOKEN, Method::DELETE, &path, None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    // Nothing that happens from now on may reach them.
    let _ = terminal.send(Message::text("whoami\n")).await;
    hub.state.events().publish(HubEvent::AgentDisconnected {
        asset_id: "nas01".to_owned(),
    });
    assert_eq!(read_to_close(&mut terminal).await.0, Some(1008));
    assert!(input.try_recv().is_err(), "the input was not passed on");
    for socket in &mut ending {
        assert_eq!(read_to_close(socket).await, (Some(1008), Vec::new()));
    }
    let event = timeout(CLOSE_WAIT, kept.next()).await.expect("in time");
    let event = event.expect("open").expect("event").to_string();
    assert!(event.contains("agent_disconnected"), "{event}");
}

/// Risk: a socket on which nothing happens stays open after access was removed.
#[tokio::test]
async fn a_quiet_socket_ends_too() {
    let hub = TestHub::start(HUB_TOKEN, "agent-token").await;
    let (id, session) = operator(&hub, "guest").await;
    let mut socket = open(&hub, &session, EVENTS).await;
    let path = format!("/api/v2/users/{id}/disable");
    post(&hub, HUB_TOKEN, &path, json!({})).await;
    assert_eq!(read_to_close(&mut socket).await, (Some(1008), Vec::new()));
}
