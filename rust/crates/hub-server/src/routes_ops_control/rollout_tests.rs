//! What a rollout may be asked to do, and who may say how it went.

use http::StatusCode;
use serde_json::{Value, json};

use super::OpsControlState;
use super::test_support::{OpsTestServer, encode_json};

const ROLLOUTS: &str = "/api/v2/updates/rollouts";

/// Risk: a client writes "succeeded" into a real rollout, or a rollout for something that
/// LabTether cannot update installs system packages instead.
#[tokio::test]
async fn results_come_from_the_devices_and_scopes_mean_what_they_say() {
    let server = OpsTestServer::start(OpsControlState::with_token("api-token")).await;
    let auth = Some("Bearer api-token");
    let rollout = |id: &str, scope: &str| {
        encode_json(
            &json!({"plan_id": id, "name": "December", "strategy": "canary",
            "target_assets": ["node-01", "node-02"], "batch_size": 1, "failure_threshold": 1,
            "scopes": [scope]}),
        )
    };
    for scope in ["firmware", "agent"] {
        let body = rollout("plan-x", scope);
        let (status, _) = server.send("POST", ROLLOUTS, auth, Some(&body)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST.as_u16(), "{scope}");
    }
    let body = rollout("plan-1", "Packages");
    let (status, _) = server.send("POST", ROLLOUTS, auth, Some(&body)).await;
    assert_eq!(status, StatusCode::CREATED.as_u16());

    let claim = encode_json(&json!({"outcomes": [{"asset_id": "node-01", "state": "succeeded"}]}));
    let path = format!("{ROLLOUTS}/plan-1/advance");
    let (status, _) = server.send("POST", &path, auth, Some(&claim)).await;
    assert_eq!(status, StatusCode::CONFLICT.as_u16());
    let (_, list) = server.send("GET", ROLLOUTS, auth, None).await;
    let list: Value = serde_json::from_slice(&list).expect("list");
    assert_eq!(list[0]["targets"][0]["state"], "pending");
}
