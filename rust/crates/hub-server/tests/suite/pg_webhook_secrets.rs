//! Signing secrets of webhooks in PostgreSQL.

use std::sync::Arc;

use axum::Router;
use axum::extract::State;
use axum::http::HeaderMap;
use axum::routing::post;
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
const WEBHOOKS: &str = "/api/v2/webhooks";

fn key(byte: u8) -> DataKey {
    DataKey::parse(&BASE64.encode(&[byte; 32]))
}

async fn start(pg: &Arc<PostgresStore>, key: DataKey) -> TestHub {
    let state = AppState::with_postgres(Arc::clone(pg), HUB_TOKEN, "shared", false, false);
    state.key().set(key);
    state.hydrate_from_postgres().await.expect("load");
    TestHub::start_with_state(state).await
}

async fn stored(pg: &PostgresStore) -> String {
    let query = sqlx::query_scalar::<Postgres, String>("SELECT secret_ciphertext FROM webhooks");
    query.fetch_one(pg.pool()).await.expect("one webhook")
}

/// Another server that notes whether each call was signed.
async fn receiver() -> (String, mpsc::UnboundedReceiver<bool>) {
    async fn note(State(sender): State<mpsc::UnboundedSender<bool>>, headers: HeaderMap) {
        let signed = headers
            .keys()
            .any(|name| name.as_str().contains("signature"));
        let _ = sender.send(signed);
    }
    let (sender, received) = mpsc::unbounded_channel();
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let url = format!("http://{}/hook", listener.local_addr().expect("address"));
    let app = Router::new().route("/hook", post(note)).with_state(sender);
    tokio::spawn(async move { axum::serve(listener, app).await });
    (url, received)
}

/// Risk: a copy of the database shows the secrets that sign webhooks, an older webhook
/// stops working when its secret is encrypted, or a lost key leads to unsigned calls.
#[tokio::test]
async fn webhook_secrets_are_encrypted_and_older_ones_move_over() {
    let Some(db) = TestPgDb::from_env("pg19_hooks").await.expect("test db") else {
        eprintln!("skipping: LABTETHER_TEST_DATABASE_URL is not set");
        return;
    };
    let pg = Arc::new(db.store().clone());
    let (url, mut received) = receiver().await;
    let hub = start(&pg, key(7)).await;
    let body = json!({"name": "Ops", "url": url, "events": ["*"], "secret": "whsec-one"});
    let (status, hook) = call(&hub, HUB_TOKEN, Method::POST, WEBHOOKS, Some(body)).await;
    assert_eq!(status, StatusCode::CREATED, "{hook}");
    let id = hook["id"].as_str().expect("id").to_owned();
    let test = format!("{WEBHOOKS}/{id}/test");
    let sealed = stored(&pg).await;
    assert!(!sealed.contains("whsec-one"), "{sealed}");
    let opened = key(7).open_text("webhook", &id, &sealed);
    assert_eq!(opened.as_deref(), Some("whsec-one"));
    assert_eq!(hub.state.has_encrypted_credentials().await, Ok(true));
    drop(hub);

    // As an older version saved it.
    let old = "UPDATE webhooks SET secret_ciphertext = 'whsec-old'";
    let changed = sqlx::query::<Postgres>(old).execute(pg.pool()).await;
    changed.expect("older row");
    let hub = start(&pg, DataKey::Missing).await;
    assert_eq!(stored(&pg).await, "whsec-old", "kept without a key");
    assert_eq!(hub.state.has_encrypted_credentials().await, Ok(false));
    let (_, delivery) = call(&hub, HUB_TOKEN, Method::POST, &test, None).await;
    assert_eq!(delivery["ok"], true, "{delivery}");
    let refused = json!({"name": "New", "url": url, "events": ["*"], "secret": "whsec-two"});
    let (status, refused) = call(&hub, HUB_TOKEN, Method::POST, WEBHOOKS, Some(refused)).await;
    assert_eq!(status, StatusCode::CONFLICT, "{refused}");
    drop(hub);

    drop(start(&pg, key(7)).await);
    let moved = stored(&pg).await;
    let opened = key(7).open_text("webhook", &id, &moved);
    assert_eq!(opened.as_deref(), Some("whsec-old"), "{moved}");
    let hub = start(&pg, key(7)).await;
    let (_, delivery) = call(&hub, HUB_TOKEN, Method::POST, &test, None).await;
    assert_eq!(delivery["ok"], true, "{delivery}");
    for _ in 0..2 {
        assert_eq!(received.recv().await, Some(true), "signed");
    }
    drop(hub);

    let hub = start(&pg, key(8)).await;
    let (_, delivery) = call(&hub, HUB_TOKEN, Method::POST, &test, None).await;
    assert_eq!(delivery["ok"], false, "{delivery}");
    let error = delivery["error"].as_str().unwrap_or_default();
    assert!(error.contains("encryption key"), "{error}");
    assert!(received.try_recv().is_err(), "nothing was sent unsigned");
    let (_, list) = call(&hub, HUB_TOKEN, Method::GET, WEBHOOKS, None).await;
    assert_eq!(list[0]["has_secret"], Value::Bool(true));
    assert_eq!(stored(&pg).await, moved, "the Hub does not touch it");
    drop(hub);
    db.cleanup().await;
}
