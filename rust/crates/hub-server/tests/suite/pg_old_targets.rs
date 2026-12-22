//! Targets that an older Hub saved by the name of a device.

use std::sync::Arc;

use http::{Method, StatusCode};
use labtether_hub_db::PostgresStore;
use labtether_hub_db::pg_test_db::TestPgDb;
use labtether_hub_server::TestHub;
use serde_json::{Value, json};

use crate::http_calls::call;

const HUB_TOKEN: &str = "hub-api-token";
const LISTS: [&str; 3] = [
    "/api/v2/schedules",
    "/api/v2/actions",
    "/api/v2/updates/plans",
];

async fn start(db: &TestPgDb) -> TestHub {
    let pg = PostgresStore::connect_and_migrate(db.database_url()).await;
    TestHub::start_with_postgres(Arc::new(pg.expect("connect")), HUB_TOKEN, "shared").await
}

async fn post(hub: &TestHub, path: &str, body: Value) -> (StatusCode, Value) {
    call(hub, HUB_TOKEN, Method::POST, path, Some(body)).await
}

async fn heartbeat(hub: &TestHub, id: &str, name: &str) {
    let beat = json!({"asset_id": id, "type": "host", "name": name, "source": "agent",
        "status": "online", "platform": "linux", "capabilities": []});
    let path = "/api/v2/agents/heartbeat";
    let (status, answer) = call(hub, "shared", Method::POST, path, Some(beat)).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
}

async fn targets(hub: &TestHub) -> Vec<Value> {
    let mut all = Vec::new();
    for path in LISTS {
        let (_, saved) = call(hub, HUB_TOKEN, Method::GET, path, None).await;
        all.push(saved[0]["targets"].clone());
    }
    all
}

/// Risk: after the update a device takes the name of an old target and gets its commands, or
/// schedules for groups and for known devices stop working.
#[tokio::test]
async fn old_device_names_become_ids_once_and_lead_nowhere_later() {
    let Some(db) = TestPgDb::from_env("pg19_old_targets").await.expect("db") else {
        eprintln!("skipping: LABTETHER_TEST_DATABASE_URL is not set");
        return;
    };
    let hub = start(&db).await;
    for (id, name) in [
        ("nas01", "Backup box"),
        ("nas02", "Twin"),
        ("nas03", "Twin"),
    ] {
        heartbeat(&hub, id, name).await;
    }
    let step = json!({"name": "One", "target": "nas01", "command": "uptime"});
    for (path, body) in [
        (
            "/api/v2/groups",
            json!({"name": "web", "asset_ids": ["nas01"]}),
        ),
        (
            LISTS[0],
            json!({"name": "Check", "cron_expr": "0 3 1 1 *", "command": "uptime",
                "targets": ["nas01"], "enabled": false}),
        ),
        (LISTS[1], json!({"name": "Check", "steps": [step]})),
        (
            LISTS[2],
            json!({"name": "OS", "targets": ["nas01"], "scopes": ["os"]}),
        ),
    ] {
        let (status, answer) = post(&hub, path, body).await;
        assert_eq!(status, StatusCode::CREATED, "{path}: {answer}");
    }
    drop(hub);

    // As the older Hub wrote them.
    let old = json!(["backup BOX", "web", "gone", "Twin", "nas02"]);
    let names = old.as_array().expect("names").iter();
    let steps: Vec<Value> = names
        .map(|name| json!({"name": "One", "target": name, "command": "uptime"}))
        .collect();
    for (update, value) in [
        ("UPDATE schedules SET targets = $1", old.clone()),
        ("UPDATE saved_actions SET steps = $1", json!(steps)),
        ("UPDATE update_plans SET plan_targets = $1", old),
    ] {
        let done = sqlx::query(update).bind(value).execute(db.pool()).await;
        assert_eq!(done.expect(update).rows_affected(), 1);
    }

    let wanted = json!([
        "nas01",
        "web",
        "gone (unknown device)",
        "Twin (unknown device)",
        "nas02"
    ]);
    let hub = start(&db).await;
    assert_eq!(targets(&hub).await, vec![wanted.clone(); 3]);
    let saved: Value = sqlx::query_scalar("SELECT targets FROM schedules")
        .fetch_one(db.pool())
        .await
        .expect("schedule");
    assert_eq!(saved, wanted);

    // Now a device takes the name, both as its name and as its id.
    heartbeat(&hub, "gone", "gone").await;
    drop(hub);
    let only_gone = json!(["gone (unknown device)"]);
    let update = sqlx::query("UPDATE schedules SET targets = $1").bind(only_gone);
    update.execute(db.pool()).await.expect("update");
    let hub = start(&db).await;
    assert_eq!(targets(&hub).await[1..], vec![wanted; 2]);
    let (_, saved) = call(&hub, HUB_TOKEN, Method::GET, LISTS[0], None).await;
    let run = format!("{}/{}/run", LISTS[0], saved[0]["id"].as_str().expect("id"));
    let (status, refused) = post(&hub, &run, json!({})).await;
    assert_eq!(status, StatusCode::CONFLICT);
    let why = "The Hub does not know which device gone is. No command was sent to it.";
    assert_eq!(refused["error"], why);
    let (_, saved) = call(&hub, HUB_TOKEN, Method::GET, LISTS[0], None).await;
    assert_eq!(saved[0]["last_error"], why);
    drop(hub);
    db.cleanup().await;
}
