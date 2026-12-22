//! A webhook gets the events that its filter names.

use std::collections::BTreeMap;
use std::time::Duration;

use axum::extract::{Path, State};
use axum::routing::post;
use axum::{Json, Router};
use http::{Method, StatusCode};
use labtether_hub_server::TestHub;
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::sync::{mpsc, watch};
use tokio::time::timeout;

use crate::http_calls::call;

const HUB_TOKEN: &str = "hub-api-token";
const AGENT_TOKEN: &str = "agent-token";

type Received = mpsc::UnboundedSender<(String, Value)>;

/// Another server that notes which webhook called it with which event.
async fn receiver() -> (String, mpsc::UnboundedReceiver<(String, Value)>) {
    async fn note(
        State(sender): State<Received>,
        Path(webhook): Path<String>,
        Json(body): Json<Value>,
    ) {
        let _ = sender.send((webhook, body["event"].clone()));
    }
    let (sender, received) = mpsc::unbounded_channel();
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let url = format!("http://{}", listener.local_addr().expect("address"));
    let app = Router::new()
        .route("/{webhook}", post(note))
        .with_state(sender);
    tokio::spawn(async move { axum::serve(listener, app).await });
    (url, received)
}

/// Risk: the filters that the Hub documents cannot be saved, or are saved and match nothing.
#[tokio::test]
async fn saved_filters_receive_the_events_they_name() {
    let hub = TestHub::start(HUB_TOKEN, AGENT_TOKEN).await;
    let (_running, shutdown) = watch::channel(false);
    let _workers = hub.state.spawn_workers(shutdown);
    let (url, mut received) = receiver().await;

    let add = async |webhook: &str, filter: &str| {
        let body = json!({"name": webhook, "url": format!("{url}/{webhook}"), "events": [filter]});
        call(
            &hub,
            HUB_TOKEN,
            Method::POST,
            "/api/v2/webhooks",
            Some(body),
        )
        .await
    };
    for (webhook, filter) in [("all", "*"), ("alerts", "alert.*"), ("agents", "agent.*")] {
        let (status, saved) = add(webhook, filter).await;
        assert_eq!(status, StatusCode::CREATED, "{filter}: {saved}");
        assert_eq!(saved["events"], json!([filter]));
    }
    for refused in [
        "al*rt",
        "alert*",
        "*.opened",
        "alert.*.x",
        "**",
        ".*",
        "*.*",
    ] {
        let (status, answer) = add("refused", refused).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{refused}: {answer}");
    }

    for (device_status, event) in [("degraded", "alert.opened"), ("online", "alert.resolved")] {
        let beat = json!({"asset_id": "nas01", "type": "host", "name": "nas01", "source": "agent",
            "status": device_status, "platform": "linux"});
        let path = "/api/v2/agents/heartbeat";
        let (status, answer) = call(&hub, AGENT_TOKEN, Method::POST, path, Some(beat)).await;
        assert!(status.is_success(), "{answer}");
        let mut got = BTreeMap::new();
        for _ in 0..2 {
            let next = timeout(Duration::from_secs(10), received.recv()).await;
            let (webhook, event) = next.expect("an event in time").expect("receiver is open");
            got.insert(webhook, event);
        }
        let both = BTreeMap::from(["alerts", "all"].map(|name| (name.to_owned(), json!(event))));
        assert_eq!(got, both, "only `*` and `alert.*` get {event}");
    }
}
