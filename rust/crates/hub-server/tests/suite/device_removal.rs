//! A device that is gone is removed with everything that is only about it, on both databases.

use std::sync::Arc;

use http::{Method, StatusCode};
use labtether_hub_db::pg_test_db::TestPgDb;
use labtether_hub_db::{PostgresStore, SqliteStore};
use labtether_hub_server::TestHub;
use labtether_hub_server::ws_broker::HubEvent;
use serde_json::{Value, json};

use crate::http_calls::call;

const HUB_TOKEN: &str = "hub-api-token";
const SHARED: &str = "shared";
const NAS: &str = "/api/v2/assets/nas01";
/// What a schedule, an action or a channel shows in the place of a removed device.
const GONE: &str = "Old storage (unknown device)";

/// Every list that can name a device.
const LISTS: [&str; 17] = [
    "/api/v2/nodes",
    "/api/v2/alerts",
    "/api/v2/alerts/rules",
    "/api/v2/alerts/silences",
    "/api/v2/groups",
    "/api/v2/edges",
    "/api/v2/topology",
    "/api/v2/web-services",
    "/api/v2/services",
    "/api/v2/consoles",
    "/api/v2/actions",
    "/api/v2/schedules",
    "/api/v2/updates/plans",
    "/api/v2/updates/rollouts",
    "/api/v2/notifications",
    "/api/v2/logs",
    "/api/v2/enrollment/devices",
];

async fn get(hub: &TestHub, path: &str) -> Value {
    let (status, answer) = call(hub, HUB_TOKEN, Method::GET, path, None).await;
    assert_eq!(status, StatusCode::OK, "{path}: {answer}");
    answer
}

async fn create(hub: &TestHub, path: &str, body: Value) -> Value {
    let (status, saved) = call(hub, HUB_TOKEN, Method::POST, path, Some(body)).await;
    assert!(status.is_success(), "{path}: {status} {saved}");
    saved
}

async fn beat(hub: &TestHub, secret: &str, id: &str, name: &str, status: &str) -> StatusCode {
    let beat = json!({"asset_id": id, "type": "host", "name": name, "source": "agent",
        "status": status, "platform": "linux", "capabilities": []});
    let path = "/api/v2/agents/heartbeat";
    call(hub, secret, Method::POST, path, Some(beat)).await.0
}

/// Lets nas01 join with a new token and returns its own key.
async fn join(hub: &TestHub) -> String {
    let path = "/api/v2/enrollment/tokens";
    let token = create(hub, path, json!({"label": "nas01"})).await;
    let token = token["token"].as_str().expect("token");
    let access = hub.state.access();
    let key = access.admit(token, "nas01").await.expect("join");
    let key = key.expect("its own key").0.clone();
    assert_eq!(access.admit(&key, "nas01").await, Ok(None));
    key
}

/// Makes one of everything that can point to nas01.
async fn point_at_the_device(hub: &TestHub) {
    let step = |target: &str| json!({"name": "One", "target": target, "command": "uptime"});
    let schedule = |name: &str, targets: Value| {
        json!({"name": name, "cron_expr": "0 3 * * *", "command": "uptime", "targets": targets,
            "enabled": true})
    };
    let rollout = |id: &str, devices: Value| {
        json!({"plan_id": id, "name": id, "strategy": "rolling", "scopes": ["os"],
            "target_assets": devices, "batch_size": 1, "failure_threshold": 1, "dry_run": true})
    };
    let plan = json!({"name": "January", "targets": ["nas01", "app01"], "scopes": ["os"]});
    let rule = json!({"name": "Hot CPU", "metric": "cpu", "comparator": "gt", "threshold": 90.0,
        "severity": "warning", "enabled": true, "asset_id": "nas01"});
    let channel = json!({"name": "Ops", "kind": "ntfy", "device_ids": ["nas01"],
        "settings": {"server": "https://ntfy.example.test", "topic": "homelab"}});
    for (path, body) in [
        (
            "/api/v2/groups",
            json!({"name": "web", "asset_ids": ["nas01", "app01"]}),
        ),
        (
            "/api/v2/topology/edges",
            json!({"source_asset_id": "app01", "target_asset_id": "nas01",
                "relationship_type": "depends_on"}),
        ),
        (
            "/api/v2/web-services",
            json!({"id": "", "name": "Photos", "category": "Media", "status": "",
                "host_asset_id": "nas01", "url": "https://photos.example.test"}),
        ),
        (
            "/api/v2/services",
            json!({"asset_id": "nas01", "name": "smbd", "state": "running"}),
        ),
        (
            "/api/v2/consoles",
            json!({"kind": "serial", "name": "Port", "asset_id": "nas01",
                "device_path": "/dev/ttyUSB0", "baud_rate": 115_200}),
        ),
        ("/api/v2/alerts/rules", rule),
        (
            "/api/v2/alerts/silences",
            json!({"asset_id": "nas01", "reason": "Fan broken", "duration_seconds": 600}),
        ),
        (
            "/api/v2/actions",
            json!({"name": "Patch", "description": "", "steps": [step("app01"), step("nas01")]}),
        ),
        (
            "/api/v2/schedules",
            schedule("Both", json!(["nas01", "app01"])),
        ),
        ("/api/v2/schedules", schedule("Only", json!(["nas01"]))),
        ("/api/v2/updates/plans", plan),
        (
            "/api/v2/updates/rollouts",
            rollout("both", json!(["app01", "nas01"])),
        ),
        (
            "/api/v2/updates/rollouts",
            rollout("only", json!(["nas01"])),
        ),
        ("/api/v2/notifications/channels", channel),
        (
            "/api/v2/logs",
            json!({"asset_id": "nas01", "source": "systemd", "level": "warning",
                "message": "disk queue high"}),
        ),
    ] {
        create(hub, path, body).await;
    }
}

async fn nothing_points_to_it(hub: &TestHub) {
    for path in LISTS {
        let answer = get(hub, path).await.to_string();
        assert!(!answer.contains("\"nas01\""), "{path}: {answer}");
    }
    let schedules = get(hub, "/api/v2/schedules").await;
    for schedule in schedules.as_array().expect("schedules") {
        let left = if schedule["name"] == "Both" {
            json!(["app01"])
        } else {
            json!([GONE])
        };
        assert_eq!(schedule["targets"], left, "{schedule}");
    }
    // The action must not run without the step that it was made for.
    let actions = get(hub, "/api/v2/actions").await;
    assert_eq!(actions[0]["steps"][1]["target"], GONE, "{actions}");
    // Without a device the channel would be for all of them.
    let channels = get(hub, "/api/v2/notifications").await;
    assert_eq!(channels["channels"][0]["device_ids"], json!([GONE]));
    let rollouts = get(hub, "/api/v2/updates/rollouts").await;
    assert_eq!(rollouts.as_array().map(Vec::len), Some(1), "{rollouts}");

    let audit = get(hub, "/api/v2/audit").await;
    let mut entries = audit.as_array().expect("audit").iter();
    let removal =
        entries.find(|entry| entry["event_type"] == "device.remove" && entry["target"] == "nas01");
    let removal = removal
        .expect("the removal is in the audit log")
        .to_string();
    assert!(removal.contains("Old storage"), "{removal}");
}

async fn it_stays_out(hub: &TestHub, old_key: &str) {
    assert!(
        !beat(hub, old_key, "nas01", "nas01", "online")
            .await
            .is_success()
    );
    assert!(
        !beat(hub, SHARED, "nas01", "nas01", "online")
            .await
            .is_success()
    );
    // This one never had a key of its own, only the token that all devices share.
    assert!(
        !beat(hub, SHARED, "old01", "old01", "online")
            .await
            .is_success()
    );
    let refused = hub.state.access().admit(SHARED, "old01").await;
    assert_eq!(refused.expect_err("removed").code, "enroll_again");
    assert_eq!(
        get(hub, "/api/v2/nodes").await.as_array().map(Vec::len),
        Some(1)
    );
}

async fn a_removed_device_is_gone(start: impl AsyncFn() -> TestHub) {
    let hub = start().await;
    let old_key = join(&hub).await;
    for (secret, id, name) in [
        (old_key.as_str(), "nas01", "Old storage"),
        (SHARED, "app01", "app01"),
        (SHARED, "old01", "old01"),
    ] {
        assert_eq!(beat(&hub, secret, id, name, "online").await, StatusCode::OK);
    }
    let offline = beat(&hub, &old_key, "nas01", "Old storage", "offline").await;
    assert_eq!(offline, StatusCode::OK);
    assert_eq!(get(&hub, "/api/v2/alerts").await[0]["active"], true);
    point_at_the_device(&hub).await;
    drop(hub);

    // The Hub knows what it saved, not only what it was told since it started.
    let hub = start().await;
    let mut events = hub.state.events().subscribe();
    for path in [NAS, "/api/v2/assets/old01"] {
        let (status, answer) = call(&hub, HUB_TOKEN, Method::DELETE, path, None).await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{path}: {answer}");
    }
    let ended = events.recv().await.expect("event");
    let HubEvent::AlertChanged { active: false, .. } = ended else {
        panic!("the alert ends first: {ended:?}");
    };
    let asset_id = "nas01".to_owned();
    assert_eq!(
        events.recv().await,
        Ok(HubEvent::DeviceRemoved { asset_id })
    );
    let (status, _) = call(&hub, HUB_TOKEN, Method::DELETE, NAS, None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    nothing_points_to_it(&hub).await;
    it_stays_out(&hub, &old_key).await;
    drop(hub);

    let hub = start().await;
    nothing_points_to_it(&hub).await;
    it_stays_out(&hub, &old_key).await;

    let new_key = join(&hub).await;
    let back = beat(&hub, &new_key, "nas01", "nas01", "online").await;
    assert_eq!(back, StatusCode::OK);
    assert!(
        !beat(&hub, &old_key, "nas01", "nas01", "online")
            .await
            .is_success()
    );
    let groups = get(&hub, "/api/v2/groups").await;
    assert_eq!(groups[0]["asset_ids"], json!(["app01"]));
}

/// Risk: a removed device comes back by itself with its old key or the shared token, something
/// still points to it after a restart, or it cannot join again.
#[tokio::test]
async fn a_removed_device_is_gone_from_sqlite() {
    let name = format!("labtether-hub-removal-{}", std::process::id());
    let folder = std::env::temp_dir().join(name);
    std::fs::create_dir_all(&folder).expect("folder");
    let url = format!("sqlite://{}", folder.join("hub.db").display());
    a_removed_device_is_gone(async || {
        let store = SqliteStore::connect_and_migrate(&url).await;
        TestHub::start_with_sqlite(Arc::new(store.expect("sqlite")), HUB_TOKEN, SHARED).await
    })
    .await;
    let _ = std::fs::remove_dir_all(&folder);
}

/// Risk: the same on PostgreSQL.
#[tokio::test]
async fn a_removed_device_is_gone_from_postgres() {
    let db = TestPgDb::from_env("pg19_device_gone").await;
    let Some(db) = db.expect("test db") else {
        eprintln!("skipping: LABTETHER_TEST_DATABASE_URL is not set");
        return;
    };
    a_removed_device_is_gone(async || {
        let store = PostgresStore::connect_and_migrate(db.database_url()).await;
        TestHub::start_with_postgres(Arc::new(store.expect("connect")), HUB_TOKEN, SHARED).await
    })
    .await;
    db.cleanup().await;
}
