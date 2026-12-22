//! Notification channels and iPhones in PostgreSQL.

use std::sync::Arc;

use axum::extract::State;
use axum::http::HeaderMap;
use axum::routing::post;
use axum::{Json, Router};
use data_encoding::BASE64;
use http::{Method, StatusCode};
use labtether_hub_db::PostgresStore;
use labtether_hub_db::pg_test_db::TestPgDb;
use labtether_hub_server::data_key::DataKey;
use labtether_hub_server::{AppState, TestHub};
use serde_json::{Value, json};
use sqlx::Postgres;
use tokio::net::TcpListener;
use tokio::sync::mpsc;

use crate::http_calls::call;

const HUB_TOKEN: &str = "hub-api-token";
const OVERVIEW: &str = "/api/v2/notifications";
const CHANNELS: &str = "/api/v2/notifications/channels";
const TOKEN: &str = "tk_made_up_access_token";
const RELAY_ID: &str = "AbCdEfGhIjKlMnOpQrStUvWxYz0123456789_-abcde";

async fn start(pg: &Arc<PostgresStore>, key: u8) -> TestHub {
    let state = AppState::with_postgres(Arc::clone(pg), HUB_TOKEN, "shared", false, false);
    state.key().set(DataKey::parse(&BASE64.encode(&[key; 32])));
    state.hydrate_from_postgres().await.expect("load");
    TestHub::start_with_state(state).await
}

/// An ntfy server that notes how each sender signed in.
async fn ntfy() -> (String, mpsc::UnboundedReceiver<String>) {
    async fn note(
        State(sender): State<mpsc::UnboundedSender<String>>,
        headers: HeaderMap,
    ) -> Json<Value> {
        let sign_in = headers.get("authorization");
        let sign_in = sign_in.and_then(|value| value.to_str().ok());
        let _ = sender.send(sign_in.unwrap_or_default().to_owned());
        Json(json!({"event": "message"}))
    }
    let (sender, received) = mpsc::unbounded_channel();
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let url = format!("http://{}", listener.local_addr().expect("address"));
    let app = Router::new().route("/", post(note)).with_state(sender);
    tokio::spawn(async move { axum::serve(listener, app).await });
    (url, received)
}

/// Every row of the tables that a copy of the database shows, as text.
async fn stored(pg: &PostgresStore) -> String {
    let rows = "SELECT string_agg(row, E'\\n') FROM ( \
                SELECT c::text AS row FROM notification_channels c \
                UNION ALL SELECT p::text FROM push_phones p \
                UNION ALL SELECT encode(s.ciphertext, 'escape') FROM encrypted_secrets s \
                UNION ALL SELECT a::text FROM audit_events a \
                UNION ALL SELECT h::text FROM audit_chain h) every_row";
    let query = sqlx::query_scalar::<Postgres, Option<String>>(rows);
    let rows = query.fetch_one(pg.pool()).await.expect("rows");
    rows.unwrap_or_default()
}

/// Risk: an answer of the Hub or a copy of the database shows a token, a restart loses the
/// token or a phone, or a changed address sends the token to another server.
#[tokio::test]
async fn channels_and_phones_survive_a_restart_and_keep_their_secrets() {
    let Some(db) = TestPgDb::from_env("pg19_notify").await.expect("test db") else {
        eprintln!("skipping: LABTETHER_TEST_DATABASE_URL is not set");
        return;
    };
    let pg = Arc::new(db.store().clone());
    let (url, mut sign_ins) = ntfy().await;
    let hub = start(&pg, 7).await;
    let mut draft = json!({
        "name": "Ops", "kind": "ntfy", "secret": TOKEN,
        "settings": {"server": url, "topic": "homelab"},
    });
    let (status, added) = call(&hub, HUB_TOKEN, Method::POST, CHANNELS, Some(draft.clone())).await;
    assert_eq!(status, StatusCode::CREATED, "{added}");
    assert_eq!(added["has_secret"], true);
    let phone = json!({
        "device_id": "iphone-1", "platform": "ios", "relay_registration_id": RELAY_ID,
        "minimum_severity": "high", "quiet_hours_enabled": null,
    });
    let register = "/api/v1/devices/register";
    let (status, answer) = call(&hub, HUB_TOKEN, Method::POST, register, Some(phone)).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let (_, seen) = call(&hub, HUB_TOKEN, Method::GET, OVERVIEW, None).await;
    let stored = stored(&pg).await;
    assert!(stored.contains("homelab") && stored.contains("iphone-1"));
    for text in [added.to_string(), seen.to_string(), stored] {
        assert!(!text.contains(TOKEN) && !text.contains(RELAY_ID), "{text}");
    }
    drop(hub);

    let hub = start(&pg, 7).await;
    let (_, seen) = call(&hub, HUB_TOKEN, Method::GET, OVERVIEW, None).await;
    assert_eq!(seen["phones"], 1);
    // The one that was added, and the one that came with the first iPhone.
    assert_eq!(seen["channels"].as_array().map(Vec::len), Some(2));
    let id = added["id"].as_str().expect("id");
    let (channel, test) = (format!("{CHANNELS}/{id}"), format!("{CHANNELS}/{id}/test"));
    let (_, sent) = call(&hub, HUB_TOKEN, Method::POST, &test, None).await;
    assert_eq!(sent["ok"], true, "{sent}");
    let sign_in = sign_ins.recv().await;
    assert_eq!(sign_in, Some(format!("Bearer {TOKEN}")));

    draft.as_object_mut().expect("object").remove("secret");
    draft["name"] = "Ops team".into();
    let (status, changed) = call(&hub, HUB_TOKEN, Method::PUT, &channel, Some(draft.clone())).await;
    assert_eq!(status, StatusCode::OK, "{changed}");
    assert_eq!(changed["has_secret"], true);
    let (elsewhere, mut other_sign_ins) = ntfy().await;
    draft["settings"]["server"] = elsewhere.into();
    for (method, path) in [(Method::PUT, &channel), (Method::POST, &test)] {
        let (status, refused) = call(&hub, HUB_TOKEN, method, path, Some(draft.clone())).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{refused}");
    }
    assert!(other_sign_ins.try_recv().is_err());
    drop(hub);

    let hub = start(&pg, 8).await;
    let (_, sent) = call(&hub, HUB_TOKEN, Method::POST, &test, None).await;
    assert_eq!(sent["ok"], false);
    let error = sent["error"].as_str().unwrap_or_default();
    assert!(error.contains("encryption key"), "{error}");
    let (_, seen) = call(&hub, HUB_TOKEN, Method::GET, OVERVIEW, None).await;
    // Both can be of the same second, so their order says nothing.
    let mut channels = seen["channels"].as_array().expect("channels").iter();
    let renamed = channels.find(|channel| channel["id"] == added["id"]);
    assert_eq!(renamed.expect("the channel")["name"], "Ops team");
    assert_eq!(seen["deliveries"].as_array().map(Vec::len), Some(2));
    drop(hub);
    db.cleanup().await;
}
