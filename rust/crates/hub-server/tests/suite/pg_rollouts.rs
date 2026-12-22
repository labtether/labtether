//! Staged rollouts on PostgreSQL, over a restart.

use std::sync::Arc;

use http::{Method, StatusCode};
use labtether_hub_db::PostgresStore;
use labtether_hub_db::pg_test_db::TestPgDb;
use labtether_hub_server::TestHub;
use serde_json::json;

use crate::http_calls::call;

const HUB_TOKEN: &str = "hub-api-token";
const ROLLOUTS: &str = "/api/v2/updates/rollouts";
const PLANS: &str = "/api/v2/updates/plans";

async fn start(db: &TestPgDb) -> TestHub {
    let pg = PostgresStore::connect_and_migrate(db.database_url()).await;
    TestHub::start_with_postgres(Arc::new(pg.expect("connect")), HUB_TOKEN, "shared").await
}

/// Risk: after a restart a rollout has no devices, so it can neither go on nor say how each
/// device did, or it shows up among the update plans, which are something else.
#[tokio::test]
async fn a_rollout_keeps_its_devices_over_a_restart() {
    let Some(db) = TestPgDb::from_env("pg19_rollouts").await.expect("test db") else {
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
    let rollout = json!({"plan_id": "plan-1", "name": "December", "strategy": "canary",
        "target_assets": ["nas01", "nas02", "nas03"], "batch_size": 1, "failure_threshold": 1,
        "dry_run": true});
    let (status, _) = call(&hub, HUB_TOKEN, Method::POST, ROLLOUTS, Some(rollout)).await;
    assert_eq!(status, StatusCode::CREATED);
    let plan = json!({"name": "Packages", "targets": ["nas01"], "scopes": ["packages"]});
    let (status, answer) = call(&hub, HUB_TOKEN, Method::POST, PLANS, Some(plan)).await;
    assert!(status.is_success(), "{answer}");
    let advance = format!("{ROLLOUTS}/plan-1/advance");
    let done = json!({"outcomes": [
        {"asset_id": "nas01", "state": "succeeded", "summary": "patched"}]});
    for body in [json!({}), done, json!({})] {
        let (status, answer) = call(&hub, HUB_TOKEN, Method::POST, &advance, Some(body)).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
    }
    drop(hub);

    let hub = start(&db).await;
    let (_, rollouts) = call(&hub, HUB_TOKEN, Method::GET, ROLLOUTS, None).await;
    let rollouts = rollouts.as_array().expect("list");
    assert_eq!(rollouts.len(), 1, "{rollouts:?}");
    let how = |index: usize, field: &str| rollouts[0]["targets"][index][field].clone();
    assert_eq!(how(0, "summary"), "patched");
    // Nobody knows how the one that was running went, so the next one is not started.
    assert_eq!(how(1, "state"), "failed");
    assert_eq!(how(1, "summary"), "The Hub restarted during this update.");
    assert_eq!(how(2, "state"), "skipped");
    let (_, plans) = call(&hub, HUB_TOKEN, Method::GET, PLANS, None).await;
    assert_eq!(plans.as_array().map(Vec::len), Some(1), "{plans}");
    assert_eq!(plans[0]["name"], "Packages");
    drop(hub);
    db.cleanup().await;
}
