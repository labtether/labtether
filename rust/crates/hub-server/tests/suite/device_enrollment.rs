//! A device joins with an enrollment token and comes back with its own credential.

use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use http::header::AUTHORIZATION;
use http::{Method, StatusCode};
use labtether_hub_server::TestHub;
use serde_json::{Value, json};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::{Error, Message};
use tokio_tungstenite::{WebSocketStream, client_async};

use crate::http_calls::call;

const HUB_TOKEN: &str = "hub-api-token";
const SHARED: &str = "shared-agent-token";

pub struct Agent {
    pub socket: WebSocketStream<TcpStream>,
}

impl Agent {
    /// Connects and registers. `Err` is the status of a refused upgrade.
    pub async fn connect(hub: &TestHub, secret: &str, asset_id: &str) -> Result<Self, StatusCode> {
        let url = format!("ws://{}/api/v2/agents/ws", hub.addr);
        let mut request = url.into_client_request().expect("request");
        let bearer = format!("Bearer {secret}").parse().expect("header");
        request.headers_mut().insert(AUTHORIZATION, bearer);
        let stream = TcpStream::connect(hub.addr).await.expect("tcp");
        let mut socket = match client_async(request, stream).await {
            Ok((socket, _)) => socket,
            Err(Error::Http(answer)) => return Err(answer.status()),
            Err(other) => panic!("connect: {other}"),
        };
        let register = json!({"kind": "register", "asset_id": asset_id, "platform": "linux"});
        let register = Message::text(register.to_string());
        socket.send(register).await.expect("register");
        Ok(Self { socket })
    }

    /// Returns the next frame, or `None` when the Hub closed the connection.
    pub async fn next(&mut self) -> Option<Value> {
        loop {
            let next = tokio::time::timeout(Duration::from_secs(5), self.socket.next());
            match next.await.expect("the Hub answers in time")? {
                Ok(Message::Text(text)) => {
                    return Some(serde_json::from_str(&text).expect("json frame"));
                }
                Ok(Message::Close(_)) | Err(_) => return None,
                Ok(_) => {}
            }
        }
    }
}

async fn new_token(hub: &TestHub, body: Value) -> String {
    let path = "/api/v2/enrollment/tokens";
    let (status, made) = call(hub, HUB_TOKEN, Method::POST, path, Some(body)).await;
    assert_eq!(status, StatusCode::CREATED, "{made}");
    made["token"].as_str().expect("token").to_owned()
}

/// Joins and returns the credential the Hub sent.
async fn join(hub: &TestHub, token: &str, asset_id: &str) -> String {
    let mut agent = Agent::connect(hub, token, asset_id)
        .await
        .expect("token is known");
    let registered = agent.next().await.expect("registered");
    assert_eq!(registered["kind"], "registered", "{registered}");
    let frame = agent.next().await.expect("credential");
    assert_eq!(frame["kind"], "device_credential", "{frame}");
    assert_eq!(frame["asset_id"], asset_id);
    frame["credential"].as_str().expect("credential").to_owned()
}

/// Connects with a credential and keeps the connection.
pub async fn come_back(hub: &TestHub, credential: &str, asset_id: &str) -> Agent {
    let mut agent = Agent::connect(hub, credential, asset_id)
        .await
        .expect("credential is known");
    let registered = agent.next().await.expect("registered");
    assert_eq!(registered["kind"], "registered", "{registered}");
    agent
}

async fn refusal_code(hub: &TestHub, secret: &str, asset_id: &str) -> Value {
    let mut agent = Agent::connect(hub, secret, asset_id)
        .await
        .expect("upgrade");
    let frame = agent.next().await.expect("error frame");
    assert_eq!(frame["kind"], "error", "{frame}");
    assert!(
        agent.next().await.is_none(),
        "the Hub closes after a refusal"
    );
    frame["code"].clone()
}

/// Risk: an enrollment token from a shell history lets somebody else connect as the device
/// after it joined, or a second device uses the same token.
#[tokio::test]
async fn token_ends_when_the_credential_is_first_used() {
    let hub = TestHub::start(HUB_TOKEN, SHARED).await;
    let token = new_token(&hub, json!({"label": "nas01"})).await;
    join(&hub, &token, "nas01").await;
    assert_eq!(
        refusal_code(&hub, &token, "nas02").await,
        "token_other_device"
    );
    // The first answer was lost: the same device may join again.
    let credential = join(&hub, &token, "nas01").await;

    let _connected = come_back(&hub, &credential, "nas01").await;
    let again = Agent::connect(&hub, &token, "nas01").await;
    assert_eq!(again.err(), Some(StatusCode::UNAUTHORIZED));
    assert_eq!(
        refusal_code(&hub, &credential, "nas02").await,
        "credential_other_device"
    );

    let heartbeat = json!({"asset_id": "nas01", "type": "server", "name": "nas01",
        "source": "agent", "status": "online", "platform": "linux", "capabilities": []});
    let path = "/api/v2/agents/heartbeat";
    let (status, _) = call(
        &hub,
        &credential,
        Method::POST,
        path,
        Some(heartbeat.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let unused = new_token(&hub, json!({"label": "nas09"})).await;
    let (status, _) = call(&hub, &unused, Method::POST, path, Some(heartbeat)).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

/// Risk: an expired enrollment token still lets a device in.
#[tokio::test]
async fn expired_token_is_refused_before_the_upgrade() {
    let hub = TestHub::start(HUB_TOKEN, SHARED).await;
    let token = new_token(&hub, json!({"label": "nas01", "ttl_seconds": 1})).await;
    tokio::time::sleep(Duration::from_millis(2_100)).await;
    let late = Agent::connect(&hub, &token, "nas01").await;
    assert_eq!(late.err(), Some(StatusCode::UNAUTHORIZED));
}

/// Risk: a device that an admin removed stays connected or comes back.
#[tokio::test]
async fn revoked_device_is_disconnected_and_can_only_join_again_with_a_new_token() {
    let hub = TestHub::start(HUB_TOKEN, SHARED).await;
    let token = new_token(&hub, json!({"label": "nas01"})).await;
    let credential = join(&hub, &token, "nas01").await;
    let mut connected = come_back(&hub, &credential, "nas01").await;

    let path = "/api/v2/enrollment/devices/nas01";
    let (status, record) = call(&hub, HUB_TOKEN, Method::DELETE, path, None).await;
    assert_eq!((status, &record["revoked"]), (StatusCode::OK, &json!(true)));
    assert!(record.get("credential_hash").is_none());
    assert!(connected.next().await.is_none(), "the open connection ends");
    let back = Agent::connect(&hub, &credential, "nas01").await;
    assert_eq!(back.err(), Some(StatusCode::UNAUTHORIZED));

    // The token that all devices share does not bring it back, however it writes its name.
    for name in ["nas01", "NAS01"] {
        assert_eq!(refusal_code(&hub, SHARED, name).await, "enroll_again");
    }
    let heartbeat = json!({"asset_id": "nas01", "type": "server", "name": "nas01",
        "source": "agent", "status": "online", "platform": "linux", "capabilities": []});
    let path = "/api/v2/agents/heartbeat";
    let (status, refused) = call(&hub, SHARED, Method::POST, path, Some(heartbeat)).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(refused["code"], "enroll_again");
    come_back(&hub, SHARED, "nas02").await;

    let token = new_token(&hub, json!({"label": "nas01"})).await;
    let credential = join(&hub, &token, "nas01").await;
    come_back(&hub, &credential, "nas01").await;
    assert_eq!(refusal_code(&hub, SHARED, "nas01").await, "has_own_key");
}

/// Risk: every device knows the shared token, so one of them could pose as an enrolled
/// device, take its connection over and get the commands meant for it.
#[tokio::test]
async fn shared_token_cannot_take_over_an_enrolled_device() {
    let hub = TestHub::start(HUB_TOKEN, SHARED).await;
    let token = new_token(&hub, json!({"label": "nas01"})).await;
    let credential = join(&hub, &token, "nas01").await;
    // Refused from the moment the Hub gave the credential out.
    assert_eq!(refusal_code(&hub, SHARED, "nas01").await, "has_own_key");
    let mut real = come_back(&hub, &credential, "nas01").await;

    let heartbeat = json!({"asset_id": "NAS01", "type": "server", "name": "nas01",
        "source": "agent", "status": "online", "platform": "linux", "capabilities": []});
    let beat = "/api/v2/agents/heartbeat";
    for name in ["nas01", " NAS01 "] {
        assert_eq!(refusal_code(&hub, SHARED, name).await, "has_own_key");
    }
    // The real device still has its connection: it gets the next command.
    let command = json!({"command": "uptime", "timeout": 1});
    let path = "/api/v2/agents/nas01/command";
    let asked = call(&hub, HUB_TOKEN, Method::POST, path, Some(command));
    let (_, frame) = tokio::join!(asked, real.next());
    assert_eq!(frame.expect("command")["kind"], "command");

    drop(real);
    let mut connected = json!(null);
    for _ in 0..50 {
        let path = "/api/v2/agents/connected";
        connected = call(&hub, HUB_TOKEN, Method::GET, path, None).await.1;
        if connected == json!([]) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(connected, json!([]));
    assert_eq!(refusal_code(&hub, SHARED, "nas01").await, "has_own_key");
    let (status, refused) = call(&hub, SHARED, Method::POST, beat, Some(heartbeat)).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(
        refused["error"],
        "nas01 has its own key. Enroll it again with a new token."
    );
    come_back(&hub, SHARED, "nas02").await;
    come_back(&hub, &credential, "nas01").await;
}

/// Risk: the agent chooses its own id, so any valid token could take over a known device.
#[tokio::test]
async fn known_device_needs_a_token_made_for_it() {
    let hub = TestHub::start(HUB_TOKEN, SHARED).await;
    let token = new_token(&hub, json!({"label": "nas01"})).await;
    let old = join(&hub, &token, "nas01").await;
    come_back(&hub, &old, "nas01").await;

    let other = new_token(&hub, json!({"label": "nas02"})).await;
    assert_eq!(refusal_code(&hub, &other, "nas01").await, "device_exists");
    come_back(&hub, &old, "nas01").await;

    let made_for = new_token(&hub, json!({"label": "nas01", "asset_id": "nas01"})).await;
    assert_eq!(
        refusal_code(&hub, &made_for, "nas03").await,
        "token_other_device"
    );
    let new = join(&hub, &made_for, "nas01").await;
    come_back(&hub, &new, "nas01").await;
    let replaced = Agent::connect(&hub, &old, "nas01").await;
    assert_eq!(replaced.err(), Some(StatusCode::UNAUTHORIZED));
}

/// Risk: a device on the shared token cannot move to its own credential, or the move leaves
/// no trace.
#[tokio::test]
async fn device_on_the_shared_token_can_move_to_its_own_credential() {
    let hub = TestHub::start(HUB_TOKEN, SHARED).await;
    let mut agent = come_back(&hub, SHARED, "nas01").await;
    let heartbeat = json!({"asset_id": "nas01", "type": "server", "name": "nas01",
        "source": "agent", "status": "online", "platform": "linux", "capabilities": []});
    let frame = json!({"kind": "heartbeat", "data": heartbeat});
    agent
        .socket
        .send(Message::text(frame.to_string()))
        .await
        .expect("heartbeat");
    for _ in 0..50 {
        let (_, nodes) = call(&hub, HUB_TOKEN, Method::GET, "/api/v2/nodes", None).await;
        if nodes.as_array().is_some_and(|nodes| nodes.len() == 1) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let token = new_token(&hub, json!({"label": "nas01"})).await;
    let credential = join(&hub, &token, "nas01").await;
    come_back(&hub, &credential, "nas01").await;
    let (_, audit) = call(&hub, HUB_TOKEN, Method::GET, "/api/v2/audit", None).await;
    let entries = audit.as_array().expect("audit list");
    assert!(
        entries
            .iter()
            .any(|entry| entry["event_type"] == "agent.moved_to_credential")
    );
}
