//! Disabling an account or revoking an API key stops its schedules and webhooks.

use std::time::Duration;

use axum::extract::State;
use axum::routing::post;
use axum::{Json, Router};
use http::{Method, StatusCode};
use labtether_hub_core::automation::ScheduleClaim;
use labtether_hub_db::{StoredAsset, unix_now};
use labtether_hub_server::TestHub;
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::sync::mpsc;
use tokio::time::timeout;

use crate::http_calls::call;

const HUB_TOKEN: &str = "hub-api-token";
const PASSWORD: &str = "correct horse 42";

pub async fn receiver() -> (String, mpsc::UnboundedReceiver<Value>) {
    async fn capture(State(tx): State<mpsc::UnboundedSender<Value>>, Json(body): Json<Value>) {
        let _ = tx.send(body);
    }
    let (tx, rx) = mpsc::unbounded_channel();
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let url = format!("http://{}/hook", listener.local_addr().expect("addr"));
    let app = Router::new().route("/hook", post(capture)).with_state(tx);
    tokio::spawn(async move { axum::serve(listener, app).await });
    (url, rx)
}

pub async fn seed_device(hub: &TestHub) {
    hub.state
        .store()
        .upsert_asset(StoredAsset {
            asset_id: "nas01".to_owned(),
            name: "nas01".to_owned(),
            status: "online".to_owned(),
            platform: "linux".to_owned(),
            capabilities: vec!["shell".to_owned()],
            last_seen_unix: unix_now(),
            ..StoredAsset::default()
        })
        .await
        .expect("seed device");
}

async fn create_operator_session(hub: &TestHub, username: &str) -> (String, String) {
    let body = json!({"username": username, "role": "operator", "password": PASSWORD});
    let (status, user) = call(hub, HUB_TOKEN, Method::POST, "/api/v2/users", Some(body)).await;
    assert_eq!(status, StatusCode::CREATED, "{user}");
    let id = user["id"].as_str().expect("user id").to_owned();

    let login = json!({"username": username, "password": PASSWORD});
    let (status, sess) = call(hub, "", Method::POST, "/api/v2/auth/login", Some(login)).await;
    assert_eq!(status, StatusCode::OK, "{sess}");
    let token = sess["token"].as_str().expect("session token").to_owned();
    (id, token)
}

pub async fn add_schedule(hub: &TestHub, token: &str, name: &str) -> String {
    let body = json!({
        "name": name,
        "cron_expr": "0 * * * *",
        "command": "uptime",
        "targets": ["nas01"],
        "enabled": true
    });
    let (status, created) = call(hub, token, Method::POST, "/api/v2/schedules", Some(body)).await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    created["id"].as_str().expect("schedule id").to_owned()
}

pub async fn add_webhook(hub: &TestHub, token: &str, name: &str, url: &str) -> String {
    let body = json!({
        "name": name,
        "url": url,
        "events": ["alert.*"],
        "enabled": true
    });
    let (status, created) = call(hub, token, Method::POST, "/api/v2/webhooks", Some(body)).await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    created["id"].as_str().expect("webhook id").to_owned()
}

pub async fn schedule_enabled(hub: &TestHub, id: &str) -> bool {
    let (status, list) = call(hub, HUB_TOKEN, Method::GET, "/api/v2/schedules", None).await;
    assert_eq!(status, StatusCode::OK, "{list}");
    list.as_array()
        .expect("schedules")
        .iter()
        .find(|item| item["id"] == id)
        .expect("schedule present")["enabled"]
        .as_bool()
        .expect("bool")
}

pub async fn webhook_enabled(hub: &TestHub, id: &str) -> bool {
    let (status, list) = call(hub, HUB_TOKEN, Method::GET, "/api/v2/webhooks", None).await;
    assert_eq!(status, StatusCode::OK, "{list}");
    list.as_array()
        .expect("webhooks")
        .iter()
        .find(|item| item["id"] == id)
        .expect("webhook present")["enabled"]
        .as_bool()
        .expect("bool")
}

/// Risk: a disabled account's schedules and webhooks keep executing commands or exfiltrating
/// events after the admin disables the account.
#[tokio::test]
async fn disabling_a_user_stops_their_schedules_and_webhooks() {
    let hub = TestHub::start(HUB_TOKEN, "agent-token").await;
    seed_device(&hub).await;
    let (url, mut received) = receiver().await;

    let (alice_id, alice_tok) = create_operator_session(&hub, "alice").await;
    let (_, bob_tok) = create_operator_session(&hub, "bob").await;

    let alice_sch = add_schedule(&hub, &alice_tok, "Alice job").await;
    let alice_wh = add_webhook(&hub, &alice_tok, "Alice hook", &url).await;
    let bob_sch = add_schedule(&hub, &bob_tok, "Bob job").await;
    let bob_wh = add_webhook(&hub, &bob_tok, "Bob hook", &url).await;

    let disable_path = format!("/api/v2/users/{alice_id}/disable");
    let (status, answer) = call(&hub, HUB_TOKEN, Method::POST, &disable_path, None).await;
    assert_eq!(status, StatusCode::OK, "{answer}");

    assert!(!schedule_enabled(&hub, &alice_sch).await);
    assert!(!webhook_enabled(&hub, &alice_wh).await);
    assert!(schedule_enabled(&hub, &bob_sch).await);
    assert!(webhook_enabled(&hub, &bob_wh).await);

    let (_, audit) = call(&hub, HUB_TOKEN, Method::GET, "/api/v2/audit", None).await;
    let audit_text = audit.to_string();
    assert!(audit_text.contains("schedule.disable"), "{audit_text}");
    assert!(audit_text.contains("webhook.disable"), "{audit_text}");
    assert!(audit_text.contains("account disabled"), "{audit_text}");

    // Defensive check: even if a user is disabled directly in AuthService without going
    // through the admin route, due schedules and webhook events are skipped and auto-disabled.
    let (carol_id, carol_tok) = create_operator_session(&hub, "carol").await;
    let carol_sch = add_schedule(&hub, &carol_tok, "Carol job").await;
    let carol_wh = add_webhook(&hub, &carol_tok, "Carol hook", &url).await;

    hub.state
        .accounts()
        .service()
        .set_user_disabled(&carol_id, true)
        .expect("disable carol directly");

    hub.state
        .fleet()
        .run_due_schedule(ScheduleClaim {
            job_id: "job-carol".to_owned(),
            schedule_id: carol_sch.clone(),
            schedule_name: "Carol job".to_owned(),
            action_id: None,
            command: "uptime".to_owned(),
            targets: vec!["nas01".to_owned()],
            group_id: None,
            scheduled_for_unix: unix_now(),
            actor_id: "carol".to_owned(),
        })
        .await;
    assert!(!schedule_enabled(&hub, &carol_sch).await);

    // Disable Bob's webhook first so only Carol's (revoked) webhook would match if not blocked.
    let bob_off = format!("/api/v2/webhooks/{bob_wh}/disable");
    let (status, _) = call(&hub, HUB_TOKEN, Method::POST, &bob_off, None).await;
    assert_eq!(status, StatusCode::OK);

    hub.state
        .fleet()
        .send_event("alert.opened", &json!({"asset_id": "nas01"}));
    assert!(
        timeout(Duration::from_millis(250), received.recv())
            .await
            .is_err(),
        "disabled user's webhook must not deliver events"
    );
    assert!(!webhook_enabled(&hub, &carol_wh).await);
}

/// Risk: revoking a compromised API key leaves its schedules and webhooks active.
#[tokio::test]
async fn revoking_an_api_key_stops_its_schedules_and_webhooks() {
    let hub = TestHub::start(HUB_TOKEN, "agent-token").await;
    seed_device(&hub).await;
    let (url, mut received) = receiver().await;

    let scopes = json!([
        "schedules:write",
        "schedules:run",
        "shell:run",
        "webhooks:write"
    ]);
    let make_key = |name: &str| {
        json!({
            "name": name,
            "role": "operator",
            "scopes": scopes
        })
    };

    let (status, k1) = call(
        &hub,
        HUB_TOKEN,
        Method::POST,
        "/api/v2/api-keys",
        Some(make_key("key-proactive")),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{k1}");
    let k1_id = k1["id"].as_str().expect("k1 id").to_owned();
    let k1_secret = k1["secret"].as_str().expect("k1 secret").to_owned();

    let (status, k2) = call(
        &hub,
        HUB_TOKEN,
        Method::POST,
        "/api/v2/api-keys",
        Some(make_key("key-defensive")),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{k2}");
    let k2_id = k2["id"].as_str().expect("k2 id").to_owned();
    let k2_secret = k2["secret"].as_str().expect("k2 secret").to_owned();

    let sch1 = add_schedule(&hub, &k1_secret, "Key 1 job").await;
    let wh1 = add_webhook(&hub, &k1_secret, "Key 1 hook", &url).await;
    let sch2 = add_schedule(&hub, &k2_secret, "Key 2 job").await;
    let wh2 = add_webhook(&hub, &k2_secret, "Key 2 hook", &url).await;

    // Proactive revoke via API disables Key 1's automation and leaves Key 2 untouched.
    let (status, _) = call(
        &hub,
        HUB_TOKEN,
        Method::DELETE,
        &format!("/api/v2/api-keys/{k1_id}"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert!(!schedule_enabled(&hub, &sch1).await);
    assert!(!webhook_enabled(&hub, &wh1).await);
    assert!(schedule_enabled(&hub, &sch2).await);
    assert!(webhook_enabled(&hub, &wh2).await);

    let (_, audit) = call(&hub, HUB_TOKEN, Method::GET, "/api/v2/audit", None).await;
    assert!(audit.to_string().contains("API key revoked"), "{audit}");

    // Defensive check when key is revoked directly in AuthService.
    hub.state
        .accounts()
        .service()
        .revoke_api_key(&k2_id)
        .expect("revoke k2 directly");

    hub.state
        .fleet()
        .run_due_schedule(ScheduleClaim {
            job_id: "job-k2".to_owned(),
            schedule_id: sch2.clone(),
            schedule_name: "Key 2 job".to_owned(),
            action_id: None,
            command: "uptime".to_owned(),
            targets: vec!["nas01".to_owned()],
            group_id: None,
            scheduled_for_unix: unix_now(),
            actor_id: "key-defensive".to_owned(),
        })
        .await;
    assert!(!schedule_enabled(&hub, &sch2).await);

    hub.state
        .fleet()
        .send_event("alert.opened", &json!({"asset_id": "nas01"}));
    assert!(
        timeout(Duration::from_millis(250), received.recv())
            .await
            .is_err(),
        "revoked key's webhook must not deliver events"
    );
    assert!(!webhook_enabled(&hub, &wh2).await);
}
