//! Log lines from agents, from the socket to the list that the Logs page reads.

use std::sync::Arc;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use http::{Method, StatusCode};
use labtether_hub_db::{SqliteStore, unix_now};
use labtether_hub_server::TestHub;
use serde_json::{Value, json};
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::Message;

use crate::access_removal::{HUB_TOKEN, Socket, open};
use crate::http_calls::call;
use crate::people::{PASSWORD, post, sign_in};

const AGENT_TOKEN: &str = "agent-token";
const LOGS: &str = "/api/v2/logs?limit=1000";

async fn start(store: &SqliteStore) -> TestHub {
    TestHub::start_with_sqlite(Arc::new(store.clone()), HUB_TOKEN, AGENT_TOKEN).await
}

async fn say(agent: &mut Socket, frame: Value) {
    let sent = agent.send(Message::text(frame.to_string())).await;
    sent.expect("send");
}

async fn hear(agent: &mut Socket) -> Value {
    let message = timeout(Duration::from_secs(8), agent.next()).await;
    let message = message.expect("in time").expect("open").expect("frame");
    serde_json::from_str(message.to_text().expect("text")).expect("json")
}

async fn join(hub: &TestHub, asset_id: &str) -> Socket {
    let mut agent = open(hub, AGENT_TOKEN, "/api/v2/agents/ws").await;
    let register = json!({"kind": "register", "asset_id": asset_id, "platform": "linux"});
    say(&mut agent, register).await;
    let registered = hear(&mut agent).await;
    assert_eq!(registered["features"], json!(["logs"]), "{registered}");
    agent
}

/// Waits until the Hub has dealt with everything sent before. It answers only what it does not
/// know.
async fn settled(agent: &mut Socket) {
    say(agent, json!({"kind": "ltqa_unknown"})).await;
    assert_eq!(hear(agent).await["kind"], "error");
}

async fn lines(hub: &TestHub, token: &str, query: &str) -> Vec<Value> {
    let path = format!("{LOGS}{query}");
    let (status, answer) = call(hub, token, Method::GET, &path, None).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    answer.as_array().expect("list").clone()
}

/// Risk: a device writes lines in the name of another, lines are gone after a restart of the Hub,
/// or people without the right to read logs see them.
#[tokio::test]
async fn lines_belong_to_the_device_that_signed_in() {
    let store = SqliteStore::in_memory().await.expect("store");
    let hub = start(&store).await;
    let mut agent = join(&hub, "nas01").await;
    let now = unix_now();
    let line = |message: &str, at: i64| {
        json!({"asset_id": "nas02", "at_unix": at, "level": "warning", "source": "sshd",
            "message": message})
    };
    let batch = json!({"asset_id": "nas02", "sent_unix": now, "lines": [
        line("first", now - 5), line(" ", now), line("second", now + 9_999)]});
    let frame = json!({"kind": "log_batch", "asset_id": "nas02", "batch": batch});
    say(&mut agent, frame).await;
    settled(&mut agent).await;

    assert!(lines(&hub, HUB_TOKEN, "&asset_id=nas02").await.is_empty());
    let kept = lines(&hub, HUB_TOKEN, "&asset_id=nas01&level=warn").await;
    let messages: Vec<_> = kept.iter().map(|line| &line["message"]).collect();
    assert_eq!(messages, ["second", "first"]);
    assert_eq!(kept[1]["timestamp_unix"], json!(now - 5));
    assert!(kept[0]["timestamp_unix"].as_i64() <= Some(unix_now()));

    let viewer = json!({"username": "vera", "role": "viewer", "password": PASSWORD});
    let (status, _) = post(&hub, HUB_TOKEN, "/api/v2/users", viewer).await;
    assert_eq!(status, StatusCode::CREATED);
    let viewer = sign_in(&hub, "vera").await;
    let (status, _) = call(&hub, &viewer, Method::GET, LOGS, None).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = post(&hub, &viewer, LOGS, kept[0].clone()).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    for stranger in ["", AGENT_TOKEN] {
        let (status, _) = call(&hub, stranger, Method::GET, LOGS, None).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }

    drop((agent, hub));
    let hub = start(&store).await;
    assert_eq!(lines(&hub, HUB_TOKEN, "&asset_id=nas01").await.len(), 2);
}

/// Risk: a device that sends without end fills the database, is cut off, or nobody learns that
/// lines are missing.
#[tokio::test]
async fn a_flood_is_cut_to_the_limit_and_the_device_stays() {
    let store = SqliteStore::in_memory().await.expect("store");
    let hub = start(&store).await;
    let mut agent = join(&hub, "nas01").await;
    let line = json!({"level": "error", "message": "é".repeat(2_000)});
    let batch = json!({"lines": vec![line; 70], "dropped": 5});
    for _ in 0..20 {
        say(&mut agent, json!({"kind": "log_batch", "batch": batch})).await;
    }
    settled(&mut agent).await;

    let kept = lines(&hub, HUB_TOKEN, "").await;
    let (own, sent): (Vec<_>, Vec<_>) = kept.iter().partition(|one| one["source"] == "labtether");
    assert!((600..=630).contains(&sent.len()), "{} lines", sent.len());
    let longest = sent.iter().filter_map(|one| one["message"].as_str());
    assert_eq!(longest.map(str::len).max(), Some(2_048));
    assert_eq!(own.len(), 1);
    let said = own[0]["message"].as_str().expect("text");
    assert_eq!(said, "25 lines were left out: too many at once");
}
