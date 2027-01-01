//! Changed and deleted groups on PostgreSQL, over a restart and a restored backup.

use std::sync::Arc;

use http::{Method, StatusCode};
use labtether_hub_db::PostgresStore;
use labtether_hub_db::pg_groups::PgAssetGroupRow;
use labtether_hub_db::pg_test_db::TestPgDb;
use labtether_hub_server::TestHub;
use serde_json::{Value, json};

use crate::http_calls::call;

const HUB_TOKEN: &str = "hub-api-token";
const GROUPS: &str = "/api/v2/groups";
const SCHEDULES: &str = "/api/v2/schedules";

/// Every start has its own pool, because the Hub closes its pool after a restore.
async fn start(db: &TestPgDb) -> TestHub {
    let pg = PostgresStore::connect_and_migrate(db.database_url()).await;
    TestHub::start_with_postgres(Arc::new(pg.expect("connect")), HUB_TOKEN, "shared").await
}

async fn send(hub: &TestHub, method: Method, path: &str, body: Value) -> (StatusCode, Value) {
    call(hub, HUB_TOKEN, method, path, Some(body)).await
}

async fn list(hub: &TestHub, path: &str) -> Value {
    call(hub, HUB_TOKEN, Method::GET, path, None).await.1
}

/// Risk: a change is only in memory, comes back half after a restart, or is reported as done
/// when it was not saved. A deleted group comes back, or a restored one does not.
#[tokio::test]
async fn group_changes_survive_a_restart_and_a_restored_backup() {
    let Some(db) = TestPgDb::from_env("pg19_group_edit")
        .await
        .expect("test db")
    else {
        eprintln!("skipping: LABTETHER_TEST_DATABASE_URL is not set");
        return;
    };
    let hub = start(&db).await;
    for id in ["nas01", "nas02", "nas03"] {
        let beat = json!({"asset_id": id, "type": "host", "name": id, "source": "agent",
            "status": "online", "platform": "linux", "capabilities": []});
        let path = "/api/v2/agents/heartbeat";
        let (status, answer) = call(&hub, "shared", Method::POST, path, Some(beat)).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
    }
    let body = json!({"name": "web", "asset_ids": ["nas01", "nas02"]});
    let (_, group) = send(&hub, Method::POST, GROUPS, body).await;
    let path = format!("{GROUPS}/{}", group["id"].as_str().expect("id"));
    let window = json!({"name": "Move", "start_unix": 1, "end_unix": 4_000_000_000_i64});
    let (status, _) = send(&hub, Method::POST, &format!("{path}/maintenance"), window).await;
    assert_eq!(status, StatusCode::CREATED);
    let schedule = json!({"name": "Check", "cron_expr": "0 3 * * *", "command": "uptime",
        "targets": ["web", "nas03"], "enabled": false});
    let (_, schedule) = send(&hub, Method::POST, SCHEDULES, schedule).await;
    let action = json!({"name": "Patch", "description": "",
        "steps": [{"name": "One", "target": "web", "command": "uptime"}]});
    let (status, _) = send(&hub, Method::POST, "/api/v2/actions", action).await;
    assert_eq!(status, StatusCode::CREATED);

    let change = json!({"version": group["version"], "name": "Web tier",
        "description": "Front", "asset_ids": ["nas03", "nas02"]});
    let (status, changed) = send(&hub, Method::PATCH, &path, change).await;
    assert_eq!(status, StatusCode::OK, "{changed}");
    assert_eq!(changed["asset_ids"], json!(["nas02", "nas03"]));
    let export = "/api/v2/backup/export";
    let (_, backup) = call(&hub, HUB_TOKEN, Method::GET, export, None).await;
    drop(hub);

    let hub = start(&db).await;
    let saved = &list(&hub, GROUPS).await[0];
    for field in [
        "name",
        "slug",
        "description",
        "asset_ids",
        "version",
        "updated_unix",
    ] {
        assert_eq!(saved[field], changed[field], "{field}");
    }
    assert_eq!(saved["maintenance_windows"][0]["name"], "Move");
    let targets = |all: Value| all[0]["targets"].clone();
    let wanted = json!(["Web tier", "nas03"]);
    assert_eq!(targets(list(&hub, SCHEDULES).await), wanted);
    assert_eq!(
        targets(list(&hub, "/api/v2/actions").await),
        json!(["Web tier"])
    );
    let (status, refused) = call(&hub, HUB_TOKEN, Method::DELETE, &path, None).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(
        refused["error"],
        "Web tier is still used by schedule Check, action Patch. Delete those first."
    );

    let actions = list(&hub, "/api/v2/actions").await;
    let used = format!("/api/v2/actions/{}", actions[0]["id"].as_str().expect("id"));
    let (status, _) = call(&hub, HUB_TOKEN, Method::DELETE, &used, None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let id = schedule["id"].as_str().expect("id");
    let used = format!("{SCHEDULES}/{id}");
    let (status, _) = call(&hub, HUB_TOKEN, Method::DELETE, &used, None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    drop(hub);
    let hub = start(&db).await;
    let (status, answer) = call(&hub, HUB_TOKEN, Method::DELETE, &path, None).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{answer}");
    drop(hub);

    let hub = start(&db).await;
    assert_eq!(list(&hub, GROUPS).await, json!([]));
    assert_eq!(
        list(&hub, "/api/v2/nodes").await.as_array().map(Vec::len),
        Some(3)
    );
    let repos = hub.state.pg_repos().expect("postgres").clone();
    let windows = repos.groups.list_maintenance_windows().await;
    assert_eq!(windows.expect("windows"), []);
    let restore = "/api/v2/backup/restore";
    let (status, answer) = send(&hub, Method::POST, restore, backup).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    drop(hub);

    let hub = start(&db).await;
    let restored = &list(&hub, GROUPS).await[0];
    assert_eq!(restored["version"], changed["version"]);
    assert_eq!(targets(list(&hub, SCHEDULES).await), wanted);

    // The database refuses the name, which the Hub does not know of.
    let repos = hub.state.pg_repos().expect("postgres").clone();
    let taken = PgAssetGroupRow {
        id: "grp-900".to_owned(),
        name: "Taken".to_owned(),
        description: String::new(),
        profile: json!({}),
        created_unix: 1,
        updated_unix: 1,
    };
    repos.groups.upsert_group(taken).await.expect("other group");
    let change = json!({"version": changed["version"], "name": "Taken", "asset_ids": []});
    let (status, refused) = send(&hub, Method::PATCH, &path, change).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{refused}");
    assert_eq!(refused["error"], "The Hub could not save this. Try again.");
    let new = json!({"name": "Taken", "asset_ids": []});
    let (status, refused) = send(&hub, Method::POST, GROUPS, new).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{refused}");
    assert_eq!(refused["error"], "The Hub could not save this. Try again.");
    let shown = list(&hub, GROUPS).await;
    assert_eq!(shown.as_array().map(Vec::len), Some(1), "{shown}");
    let id = group["id"].as_str().expect("id");
    let members = repos.groups.list_group_members(id).await;
    assert_eq!(members.expect("members"), ["nas02", "nas03"]);
    assert_eq!(list(&hub, GROUPS).await[0]["name"], "Web tier");
    drop(hub);
    db.cleanup().await;
}
