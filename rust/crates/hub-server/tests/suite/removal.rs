//! Deleting saved actions, alert rules and connections, and refusing while they are in use.

use http::{Method, StatusCode};
use labtether_client_core::{ClientError, HubClient};
use labtether_hub_server::TestHub;
use serde_json::{Value, json};

use crate::group_targets::{HUB_TOKEN, SHARED, heartbeat, post};
use crate::http_calls::call;

const ACTIONS: &str = "/api/v2/actions";
const RULES: &str = "/api/v2/alerts/rules";
const SILENCES: &str = "/api/v2/alerts/silences";
const EDGES: &str = "/api/v2/topology/edges";

async fn get(hub: &TestHub, path: &str) -> Value {
    let (status, answer) = call(hub, HUB_TOKEN, Method::GET, path, None).await;
    assert_eq!(status, StatusCode::OK, "{path}: {answer}");
    answer
}

async fn create(hub: &TestHub, path: &str, body: Value) -> String {
    let (status, saved) = post(hub, path, body).await;
    assert_eq!(status, StatusCode::CREATED, "{path}: {saved}");
    saved["id"].as_str().expect("id").to_owned()
}

/// A Hub with an action that a schedule runs, a silenced alert rule and a connection.
async fn hub_with_everything() -> (TestHub, [String; 3]) {
    let hub = TestHub::start(HUB_TOKEN, SHARED).await;
    for id in ["nas01", "nas02"] {
        assert_eq!(heartbeat(&hub, id, id).await.0, StatusCode::OK);
    }
    let steps = json!([{"name": "One", "target": "nas01", "command": "uptime"}]);
    let action = json!({"name": "Patch", "description": "", "steps": steps});
    let action = create(&hub, ACTIONS, action).await;
    let rule = json!({"name": "Hot CPU", "metric": "cpu", "comparator": "gt", "threshold": 90.0,
        "severity": "warning", "enabled": true});
    let rule = create(&hub, RULES, rule).await;
    let edge = json!({"source_asset_id": "nas01", "target_asset_id": "nas02",
        "relationship_type": "depends_on"});
    let edge = create(&hub, EDGES, edge).await;
    (hub, [action, rule, edge])
}

fn refusal(answer: Result<(), ClientError>) -> (u16, String) {
    match answer {
        Err(ClientError::HttpStatus { status, message }) => (status, message),
        other => panic!("must be refused: {other:?}"),
    }
}

/// Risk: a schedule keeps running for an action that is gone, or a silence stays for a rule
/// that is gone.
#[tokio::test]
async fn what_is_in_use_stays_and_the_refusal_names_the_user() {
    let (hub, [action, rule, edge]) = hub_with_everything().await;
    let client = HubClient::new(&hub.base_url(), Some(HUB_TOKEN.to_owned())).expect("client");
    let schedule = json!({"name": "Nightly", "cron_expr": "0 3 * * *", "action_id": action,
        "enabled": false});
    let schedule_id = create(&hub, "/api/v2/schedules", schedule.clone()).await;
    let silence = json!({"rule_id": rule, "reason": "Fan broken", "duration_seconds": 600});
    let silence_id = create(&hub, SILENCES, silence.clone()).await;

    let (status, why) = refusal(client.delete_action(&action).await);
    assert_eq!(status, 409);
    assert!(
        why.contains("Patch is still used by schedule Nightly. Delete those first."),
        "{why}"
    );
    let (status, why) = refusal(client.delete_alert_rule(&rule).await);
    assert_eq!(status, 409);
    assert!(
        why.contains("Hot CPU is still used by alert silence Fan broken. Delete those first."),
        "{why}"
    );
    assert_eq!(get(&hub, ACTIONS).await[0]["id"], json!(action));
    assert_eq!(get(&hub, RULES).await[0]["id"], json!(rule));

    client.delete_schedule(&schedule_id).await.expect("unused");
    client.end_alert_silence(&silence_id).await.expect("ended");
    client.delete_action(&action).await.expect("delete action");
    client.delete_alert_rule(&rule).await.expect("delete rule");
    client.delete_edge(&edge).await.expect("delete connection");
    for path in [ACTIONS, RULES, "/api/v2/edges"] {
        assert_eq!(get(&hub, path).await, json!([]), "{path}");
    }
    let nodes = get(&hub, "/api/v2/nodes").await;
    assert_eq!(nodes.as_array().map(Vec::len), Some(2), "devices stay");

    // Nothing new can be saved for them either.
    for (path, body) in [("/api/v2/schedules", schedule), (SILENCES, silence)] {
        let (status, answer) = post(&hub, path, body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{path}: {answer}");
    }
    for gone in [
        client.delete_action(&action).await,
        client.delete_alert_rule(&rule).await,
        client.delete_edge(&edge).await,
    ] {
        assert_eq!(refusal(gone).0, 404);
    }
    let audit = get(&hub, "/api/v2/audit").await.to_string();
    for entry in [
        "action.delete",
        "alert.rule.deleted",
        "topology.edge.delete",
    ] {
        assert!(audit.contains(entry), "{entry}: {audit}");
    }
}

/// Risk: a key that may only read, or only run actions, deletes them.
#[tokio::test]
async fn deleting_needs_the_write_scope() {
    let (hub, [action, rule, edge]) = hub_with_everything().await;
    let scopes = [
        "actions:read",
        "actions:run",
        "alerts:read",
        "topology:read",
    ];
    let key = json!({"name": "Runner", "role": "operator", "scopes": scopes});
    let (_, key) = post(&hub, "/api/v2/api-keys", key).await;
    let key = key["secret"].as_str().expect("secret");
    for (path, id, list) in [
        (ACTIONS, action, ACTIONS),
        (RULES, rule, RULES),
        (EDGES, edge, "/api/v2/edges"),
    ] {
        let (status, _) = call(&hub, key, Method::DELETE, &format!("{path}/{id}"), None).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{path}");
        assert_eq!(get(&hub, list).await[0]["id"], json!(id));
    }
}
