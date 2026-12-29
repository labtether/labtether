//! Live PostgreSQL 19 persistence tests for Live Activity registrations and self-service
//! account deletion across Hub restarts.

use std::sync::Arc;

use axum::routing::post;
use axum::{Json, Router};
use http::{Method, StatusCode};
use labtether_hub_db::pg_live_activities::{PgLiveActivitiesRepo, PgLiveActivityRow};
use labtether_hub_db::pg_test_db::TestPgDb;
use labtether_hub_db::{PostgresStore, unix_now};
use labtether_hub_server::routes_parity::push::PushRelayForwarder;
use labtether_hub_server::{TestHub, serve_pq_tls};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::sync::oneshot;

use crate::http_calls::call;
use crate::people::{HUB_TOKEN, PASSWORD, audit, create_owner, password, sign_in};
use crate::pki::shared_test_pki;

const ACTIVE_RELAY_ID: &str = "AbCdEfGhIjKlMnOpQrStUvWxYz0123456789_-abcde";
const STALE_RELAY_ID: &str = "GONE_EfGhIjKlMnOpQrStUvWxYz0123456789_-abcd";

async fn start_pg_hub(db: &TestPgDb) -> TestHub {
    let pg = PostgresStore::connect_and_migrate(db.database_url())
        .await
        .expect("connect and migrate");
    TestHub::start_with_postgres(Arc::new(pg), HUB_TOKEN, "shared-agent").await
}

/// Risk: Live Activity registrations are lost on Hub restart, expired rows stay in PostgreSQL,
/// or `DELETE` / relay `404`/`410` fails to remove persisted rows.
#[tokio::test]
async fn live_activities_persist_across_restart_prune_expired_and_remove_on_delete_and_410() {
    let Some(db) = TestPgDb::from_env("pg19_live_activities")
        .await
        .expect("test db")
    else {
        eprintln!("skipping: LABTETHER_TEST_DATABASE_URL is not set");
        return;
    };

    let hub = start_pg_hub(&db).await;

    // Register two Live Activities over HTTP.
    let (st, reg_active) = call(
        &hub,
        HUB_TOKEN,
        Method::PUT,
        "/live-activities/incidents/inc-100/activities/act-keep",
        Some(json!({
            "device_id": "ios-keep",
            "relay_registration_id": ACTIVE_RELAY_ID,
            "bundle_id": "com.labtether.mobile",
            "environment": "production",
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{reg_active}");
    let keep_reg_id = reg_active["registration_id"]
        .as_str()
        .expect("reg id")
        .to_owned();

    let (st, reg_stale) = call(
        &hub,
        HUB_TOKEN,
        Method::PUT,
        "/live-activities/incidents/inc-100/activities/act-stale",
        Some(json!({
            "device_id": "ios-stale",
            "relay_registration_id": STALE_RELAY_ID,
            "bundle_id": "com.labtether.mobile",
            "environment": "production",
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{reg_stale}");

    // Seed an already-expired row directly in PostgreSQL to verify startup pruning.
    let repo = PgLiveActivitiesRepo::new(db.store().pool().clone());
    repo.upsert(&PgLiveActivityRow {
        incident_id: "inc-100".to_owned(),
        activity_id: "act-expired".to_owned(),
        registration_id: "lat_99".to_owned(),
        device_id: "ios-expired".to_owned(),
        push_transport: "relay".to_owned(),
        relay_registration_id: Some(ACTIVE_RELAY_ID.to_owned()),
        owner_user_id: "api-token".to_owned(),
        updated_at: unix_now() - 86_400,
        expires_at: unix_now() - 60,
    })
    .await
    .expect("seed expired row");
    drop(hub);

    // Restart Hub against same PostgreSQL database: unexpired rows load, expired row is pruned.
    let hub = start_pg_hub(&db).await;
    assert_eq!(hub.state.parity().live_activity_count(), 2);
    let rows = repo.list_unexpired(0).await.expect("list all rows");
    assert_eq!(
        rows.len(),
        2,
        "expired row must be pruned from PostgreSQL on startup"
    );

    // Re-registering preserves the persisted registration_id.
    let (st, updated) = call(
        &hub,
        HUB_TOKEN,
        Method::PUT,
        "/live-activities/incidents/inc-100/activities/act-keep",
        Some(json!({
            "device_id": "ios-keep",
            "relay_registration_id": ACTIVE_RELAY_ID,
            "bundle_id": "com.labtether.mobile",
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{updated}");
    assert_eq!(updated["registration_id"], keep_reg_id);

    // Start PQ HTTPS fake push relay returning 200 for ACTIVE_RELAY_ID and 410 for STALE_RELAY_ID.
    let pki = shared_test_pki();
    let ca_pem = std::str::from_utf8(pki.ca_pem()).expect("utf8 ca");
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind relay");
    let relay_addr = listener.local_addr().expect("relay addr");
    let relay_app = Router::new().route(
        "/v1/push",
        post(|Json(payload): Json<Value>| async move {
            let id = payload["registration_id"].as_str().unwrap_or("");
            if id == STALE_RELAY_ID {
                (StatusCode::GONE, Json(json!({ "error": "unregistered" })))
            } else {
                (StatusCode::OK, Json(json!({ "ok": true })))
            }
        }),
    );
    let (tx, rx) = oneshot::channel();
    let relay_task = tokio::spawn(async move {
        let _ = serve_pq_tls(
            listener,
            relay_app,
            pki.server_certs(),
            pki.server_key(),
            true,
            async {
                let _ = rx.await;
            },
        )
        .await;
    });

    let forwarder = Arc::new(
        PushRelayForwarder::new(&format!("https://{relay_addr}"), true, Some(ca_pem))
            .expect("relay forwarder"),
    );
    hub.state.parity().set_live_activity_relay(Some(forwarder));

    let outcomes = hub
        .state
        .parity()
        .forward_live_activity_push("inc-100", &json!({ "aps": { "event": "update" } }))
        .await;
    assert_eq!(outcomes.len(), 2);
    assert_eq!(hub.state.parity().live_activity_count(), 1);
    drop(hub);

    // Restart again: verify the 410-pruned row is gone from PG and only act-keep remains.
    let hub = start_pg_hub(&db).await;
    assert_eq!(hub.state.parity().live_activity_count(), 1);

    // Explicit DELETE removes act-keep from both memory and PostgreSQL.
    let (st, _) = call(
        &hub,
        HUB_TOKEN,
        Method::DELETE,
        "/live-activities/incidents/inc-100/activities/act-keep",
        None,
    )
    .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    drop(hub);

    let hub = start_pg_hub(&db).await;
    assert_eq!(hub.state.parity().live_activity_count(), 0);
    drop(hub);

    let _ = tx.send(());
    let _ = relay_task.await;
    db.cleanup().await;
}

/// Risk: self-deleted accounts, sessions, API keys, push phones, Live Activities, or disabled
/// schedules/webhooks reappear after a PostgreSQL-backed Hub restarts.
#[tokio::test]
async fn pg_self_service_account_deletion_survives_restart() {
    let Some(db) = TestPgDb::from_env("pg19_account_delete")
        .await
        .expect("test db")
    else {
        eprintln!("skipping: LABTETHER_TEST_DATABASE_URL is not set");
        return;
    };

    let hub = start_pg_hub(&db).await;
    create_owner(&hub, "owner").await;
    let owner_session = sign_in(&hub, "owner").await;

    let (st, _) = call(
        &hub,
        "shared-agent",
        Method::POST,
        "/api/v2/agents/heartbeat",
        Some(json!({
            "asset_id": "nas01",
            "name": "nas01",
            "status": "online",
            "platform": "linux",
            "capabilities": [],
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, _) = call(
        &hub,
        &owner_session,
        Method::POST,
        "/api/v2/users",
        Some(json!({
            "username": "bob",
            "display_name": "Bob",
            "role": "admin",
            "password": PASSWORD,
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let bob_session = sign_in(&hub, "bob").await;

    let (st, key_resp) = call(
        &hub,
        &bob_session,
        Method::POST,
        "/api/v2/api-keys",
        Some(json!({
            "name": "bob-key",
            "role": "admin",
            "scopes": ["*"],
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{key_resp}");
    let bob_key = key_resp["secret"].as_str().expect("secret").to_owned();

    let (st, _) = call(
        &hub,
        &bob_session,
        Method::POST,
        "/api/v1/devices/register",
        Some(json!({
            "device_id": "bob-pg-phone",
            "platform": "ios",
            "relay_registration_id": ACTIVE_RELAY_ID,
            "bundle_id": "com.labtether.mobile",
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, _) = call(
        &hub,
        &bob_session,
        Method::PUT,
        "/live-activities/incidents/inc-pg/activities/act-bob",
        Some(json!({
            "device_id": "bob-pg-phone",
            "relay_registration_id": ACTIVE_RELAY_ID,
            "bundle_id": "com.labtether.mobile",
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, sched) = call(
        &hub,
        &bob_session,
        Method::POST,
        "/api/v2/schedules",
        Some(json!({
            "name": "Bob PG schedule",
            "cron_expr": "0 4 * * *",
            "command": "uptime",
            "targets": ["nas01"],
            "enabled": true,
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{sched}");
    let sched_id = sched["id"].as_str().expect("sched id").to_owned();

    let (st, del) = call(
        &hub,
        &bob_session,
        Method::DELETE,
        "/api/v2/auth/account",
        Some(json!({ "password": PASSWORD })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{del}");
    assert_eq!(del["ok"], true);
    drop(hub);

    // Restart Hub against the same database and confirm everything stayed revoked/disabled.
    let hub = start_pg_hub(&db).await;
    assert_eq!(hub.state.parity().live_activity_count(), 0);

    let (st, _) = call(&hub, &bob_session, Method::GET, "/api/v2/auth/me", None).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);

    let (st, _) = call(&hub, &bob_key, Method::GET, "/api/v2/nodes", None).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);

    let (st, _) = password(&hub, "bob", PASSWORD).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);

    let (_, notify) = call(
        &hub,
        &owner_session,
        Method::GET,
        "/api/v2/notifications",
        None,
    )
    .await;
    assert_eq!(notify["phones"], 0);

    let (_, schedules) = call(&hub, &owner_session, Method::GET, "/api/v2/schedules", None).await;
    let bob_sched = schedules
        .as_array()
        .expect("schedules")
        .iter()
        .find(|s| s["id"] == sched_id)
        .expect("schedule present");
    assert_eq!(bob_sched["enabled"], false);

    let events = audit(&hub, "account.delete").await;
    assert!(
        events
            .iter()
            .any(|(actor, outcome, _)| actor == "bob" && outcome == "applied"),
        "{events:?}"
    );

    drop(hub);
    db.cleanup().await;
}
