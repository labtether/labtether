//! Loopback HTTP integration tests for the operations control plane sub-router.

use std::sync::Arc;

use http::StatusCode;
use labtether_hub_core::groups::{GroupProfile, MaintenanceWindow};
use labtether_hub_core::operations::{
    PowerAction, PowerRequest, PowerRequestStatus, RolloutStrategy, SettingKey, SettingSource,
    SettingValue, UpdatePlan, UpdatePlanStatus, UpdateTargetState,
};
use labtether_hub_db::unix_now;
use serde_json::json;
use tokio::sync::mpsc;

use crate::ws_broker::{BrokerFrame, CommandReply};

use super::test_support::{OpsTestServer, encode_json};
use super::{ErrorBody, MAINTENANCE_BLOCK_MESSAGE, OpsControlState, SettingEntry};

/// Risk: any operations endpoint parsing bodies before checking bearer auth exposes
/// unauthenticated callers to power control, file browsing, setting changes, or rollouts.
#[tokio::test]
async fn all_ops_endpoints_require_bearer_auth_before_body_parsing() {
    let server = OpsTestServer::start(OpsControlState::with_token("api-secret")).await;
    let endpoints = [
        ("POST", "/api/v2/assets/node-01/power"),
        ("GET", "/api/v2/assets/node-01/power"),
        ("POST", "/api/v2/assets/node-01/files/list"),
        ("GET", "/api/v2/settings"),
        ("PATCH", "/api/v2/settings/console.poll_interval_seconds"),
        ("POST", "/api/v2/updates/rollouts"),
        ("GET", "/api/v2/updates/rollouts"),
        ("POST", "/api/v2/updates/rollouts/plan-01/advance"),
    ];

    for (method, path) in endpoints {
        let (missing, _) = server.send(method, path, None, Some(b"{not-json")).await;
        assert_eq!(
            missing,
            StatusCode::UNAUTHORIZED.as_u16(),
            "{method} {path}"
        );
        for bad_auth in ["Bearer ", "Bearer wrong", "Basic dXNlcjpwYXNz"] {
            let (status, _) = server.send(method, path, Some(bad_auth), None).await;
            assert_eq!(
                status,
                StatusCode::UNAUTHORIZED.as_u16(),
                "{method} {path} auth={bad_auth:?}"
            );
        }
    }

    server.state.revoke_token("api-secret");
    let (revoked, _) = server
        .send("GET", "/api/v2/settings", Some("Bearer api-secret"), None)
        .await;
    assert_eq!(revoked, StatusCode::UNAUTHORIZED.as_u16());
}

/// Risk: rebooting hosts during an active maintenance window risks outages, while
/// blocking Wake-on-LAN or failing to record attempts breaks recovery and audit trails.
#[tokio::test]
async fn power_actions_respect_maintenance_windows_and_allow_wake_with_valid_mac() {
    let server = OpsTestServer::start(OpsControlState::with_token("api-token")).await;
    let auth = Some("Bearer api-token");
    let now = unix_now();

    {
        let groups = server.state.groups().write().expect("write groups lock");
        groups
            .create_group("grp-prod", "Production", "", GroupProfile::default(), now)
            .expect("create group");
        groups
            .add_member("grp-prod", "Node-01")
            .expect("add member");
        groups
            .create_maintenance_window(MaintenanceWindow {
                id: "win-01".to_owned(),
                group_id: "grp-prod".to_owned(),
                reason: "storage upgrade".to_owned(),
                starts_unix: now - 60,
                ends_unix: now + 300,
                suppress_alerts: true,
                block_power_actions: true,
                created_by: "admin".to_owned(),
                cancelled: false,
            })
            .expect("create window");
    }

    let reboot_req = encode_json(&json!({
        "action": "reboot",
        "reason": "kernel patch"
    }));
    let (status, body) = server
        .send(
            "POST",
            "/api/v2/assets/node-01/power",
            auth,
            Some(&reboot_req),
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT.as_u16());
    let err: ErrorBody = serde_json::from_slice(&body).expect("decode conflict body");
    assert_eq!(err.error, MAINTENANCE_BLOCK_MESSAGE);

    let bad_wake = encode_json(&json!({
        "action": "wake_on_lan",
        "reason": "bring online",
        "mac_address": "not-a-mac"
    }));
    let (status, _) = server
        .send(
            "POST",
            "/api/v2/assets/node-01/power",
            auth,
            Some(&bad_wake),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST.as_u16());

    let wake_req = encode_json(&json!({
        "action": "wake_on_lan",
        "reason": "bring online",
        "mac_address": "AA-BB-CC-DD-EE-FF"
    }));
    let (status, body) = server
        .send(
            "POST",
            "/api/v2/assets/node-01/power",
            auth,
            Some(&wake_req),
        )
        .await;
    assert_eq!(status, StatusCode::OK.as_u16());
    let wake: PowerRequest = serde_json::from_slice(&body).expect("decode wake request");
    assert_eq!(wake.asset_id, "node-01");
    assert_eq!(wake.action, PowerAction::Wake);
    assert_eq!(wake.status, PowerRequestStatus::Dispatched);
    assert_eq!(wake.mac_address.as_deref(), Some("aa:bb:cc:dd:ee:ff"));

    answer_commands(&server, "node-01", "ok", "{\"status\":\"accepted\"}");
    let forced_reboot = encode_json(&json!({
        "action": "reboot",
        "reason": "emergency recovery",
        "force": true
    }));
    let (status, _) = server
        .send(
            "POST",
            "/api/v2/assets/node-01/power",
            auth,
            Some(&forced_reboot),
        )
        .await;
    assert_eq!(status, StatusCode::OK.as_u16());

    // Risk: a restart that never reached the device is reported as done.
    let path = "/api/v2/assets/node-02/power";
    let (status, body) = server.send("POST", path, auth, Some(&reboot_req)).await;
    assert_eq!(status, StatusCode::CONFLICT.as_u16());
    let err: ErrorBody = serde_json::from_slice(&body).expect("decode refusal");
    assert_eq!(err.error, "node-02 is not connected.");

    answer_commands(&server, "node-02", "error", "{\"error\":\"Access denied\"}");
    let (status, body) = server.send("POST", path, auth, Some(&reboot_req)).await;
    assert_eq!(status, StatusCode::BAD_GATEWAY.as_u16());
    let err: ErrorBody = serde_json::from_slice(&body).expect("decode failure");
    assert_eq!(err.error, "node-02 could not restart: Access denied.");
    let (_, body) = server.send("GET", path, auth, None).await;
    let history: Vec<PowerRequest> = serde_json::from_slice(&body).expect("decode history");
    assert!(
        history
            .iter()
            .all(|entry| entry.action == PowerAction::Reboot
                && entry.status == PowerRequestStatus::Failed)
    );

    let (status, body) = server
        .send("GET", "/api/v2/assets/NODE-01/power", auth, None)
        .await;
    assert_eq!(status, StatusCode::OK.as_u16());
    let history: Vec<PowerRequest> = serde_json::from_slice(&body).expect("decode power history");
    assert_eq!(history.len(), 4);
    assert_eq!(history[0].status, PowerRequestStatus::Blocked);
    assert_eq!(history[1].status, PowerRequestStatus::Blocked);
    assert_eq!(history[2].status, PowerRequestStatus::Dispatched);
    assert_eq!(history[3].status, PowerRequestStatus::Succeeded);
}

/// Connects a device that can use power actions and gives every command the same answer.
fn answer_commands(
    server: &OpsTestServer,
    asset_id: &str,
    status: &'static str,
    output: &'static str,
) {
    let (tx, mut rx) = mpsc::channel(8);
    let agents = Arc::clone(server.state.agents());
    agents
        .register_session(asset_id, "linux", vec!["power".to_owned()], tx)
        .expect("register agent");
    tokio::spawn(async move {
        while let Some(BrokerFrame::Command { request_id, .. }) = rx.recv().await {
            let reply = CommandReply {
                status: status.to_owned(),
                output: output.to_owned(),
                exit_code: None,
            };
            agents.resolve_reply(&request_id, reply);
        }
    });
}

/// Risk: accepting path traversal, NUL bytes, or misreporting disconnected agents
/// enables unauthorized directory listing or hanging requests.
#[tokio::test]
async fn file_list_rejects_traversal_and_disconnected_devices() {
    let server = OpsTestServer::start(OpsControlState::with_token("api-token")).await;
    let auth = Some("Bearer api-token");

    for bad_path in [
        "",
        "   ",
        "../etc/passwd",
        "/var/../etc",
        "/var\0/log",
        "..\\win",
    ] {
        let req = encode_json(&json!({"path": bad_path}));
        let (status, _) = server
            .send(
                "POST",
                "/api/v2/assets/node-01/files/list",
                auth,
                Some(&req),
            )
            .await;
        assert_eq!(
            status,
            StatusCode::BAD_REQUEST.as_u16(),
            "path={bad_path:?}"
        );
    }

    let ok_req = encode_json(&json!({
        "path": "/var/log",
        "show_hidden": true,
        "timeout_seconds": 5
    }));
    let (status, _) = server
        .send(
            "POST",
            "/api/v2/assets/node-01/files/list",
            auth,
            Some(&ok_req),
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT.as_u16());

    let (tx, mut rx) = mpsc::channel(8);
    server
        .state
        .agents()
        .register_session("Node-01", "linux", vec!["files".to_owned()], tx)
        .expect("register node-01");

    let agents = Arc::clone(server.state.agents());
    let responder = tokio::spawn(async move {
        if let Some(BrokerFrame::Command {
            request_id,
            command,
        }) = rx.recv().await
        {
            assert!(command.command.starts_with("files.list:"));
            assert!(command.command.contains("/var/log"));
            assert_eq!(command.timeout, 5);
            agents.resolve_reply(
                &request_id,
                CommandReply {
                    status: "ok".to_owned(),
                    output: "syslog\n".to_owned(),
                    exit_code: Some(0),
                },
            );
        }
    });

    let (status, body) = server
        .send(
            "POST",
            "/api/v2/assets/node-01/files/list",
            auth,
            Some(&ok_req),
        )
        .await;
    assert_eq!(status, StatusCode::OK.as_u16());
    let reply: CommandReply = serde_json::from_slice(&body).expect("decode file list reply");
    assert_eq!(reply.status, "ok");
    assert_eq!(reply.output, "syslog\n");
    responder.await.expect("join responder");
}

/// Risk: accepting unknown keys, wrong types, or out-of-range runtime settings can
/// overload agents, purge history, or weaken transport settings.
#[tokio::test]
async fn settings_list_valid_patch_invalid_type_and_unknown_key() {
    let server = OpsTestServer::start(OpsControlState::with_token("api-token")).await;
    let auth = Some("Bearer api-token");

    let (status, body) = server.send("GET", "/api/v2/settings", auth, None).await;
    assert_eq!(status, StatusCode::OK.as_u16());
    let entries: Vec<SettingEntry> = serde_json::from_slice(&body).expect("decode settings");
    assert_eq!(entries.len(), SettingKey::ALL.len());
    assert!(
        entries
            .iter()
            .any(|entry| entry.key == "console.poll_interval_seconds")
    );

    let patch_ok = encode_json(&json!({
        "value": {"type": "integer", "value": 15}
    }));
    let (status, body) = server
        .send(
            "PATCH",
            "/api/v2/settings/console.poll_interval_seconds",
            auth,
            Some(&patch_ok),
        )
        .await;
    assert_eq!(status, StatusCode::OK.as_u16());
    let updated: SettingEntry = serde_json::from_slice(&body).expect("decode updated setting");
    assert_eq!(updated.key, "console.poll_interval_seconds");
    assert_eq!(updated.value, SettingValue::Integer(15));
    assert_eq!(updated.source, SettingSource::Ui);

    let wrong_type = encode_json(&json!({
        "value": {"type": "boolean", "value": true}
    }));
    let (status, _) = server
        .send(
            "PATCH",
            "/api/v2/settings/console.poll_interval_seconds",
            auth,
            Some(&wrong_type),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST.as_u16());

    let out_of_bounds = encode_json(&json!({
        "value": {"type": "integer", "value": 1}
    }));
    let (status, _) = server
        .send(
            "PATCH",
            "/api/v2/settings/console.poll_interval_seconds",
            auth,
            Some(&out_of_bounds),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST.as_u16());

    let (status, _) = server
        .send(
            "PATCH",
            "/api/v2/settings/unknown.setting",
            auth,
            Some(&patch_ok),
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND.as_u16());
}

/// Risk: update rollouts ignoring stage ordering, missing plans, or failure thresholds
/// can deploy broken updates across every host at once.
#[tokio::test]
async fn rollouts_create_list_advance_and_missing_plan_404() {
    let server = OpsTestServer::start(OpsControlState::with_token("api-token")).await;
    let auth = Some("Bearer api-token");

    let create_req = encode_json(&json!({
        "plan_id": "plan-01",
        "name": "Security patches",
        "strategy": "canary",
        "target_assets": ["node-01", "node-02", "node-03"],
        "batch_size": 2,
        "failure_threshold": 1,
        "dry_run": true
    }));
    let (status, body) = server
        .send("POST", "/api/v2/updates/rollouts", auth, Some(&create_req))
        .await;
    assert_eq!(status, StatusCode::CREATED.as_u16());
    let created: UpdatePlan = serde_json::from_slice(&body).expect("decode created plan");
    assert_eq!(created.plan_id, "plan-01");
    assert_eq!(created.strategy, RolloutStrategy::Canary);
    assert_eq!(created.status, UpdatePlanStatus::Pending);

    let (status, body) = server
        .send("GET", "/api/v2/updates/rollouts", auth, None)
        .await;
    assert_eq!(status, StatusCode::OK.as_u16());
    let listed: Vec<UpdatePlan> = serde_json::from_slice(&body).expect("decode rollout list");
    assert_eq!(listed.len(), 1);

    // Stage 1 cannot advance before canary stage 0 finishes.
    let skip_stage = encode_json(&json!({
        "outcomes": [{"asset_id": "node-02", "state": "succeeded"}]
    }));
    let (status, _) = server
        .send(
            "POST",
            "/api/v2/updates/rollouts/plan-01/advance",
            auth,
            Some(&skip_stage),
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT.as_u16());

    // Advancing with no body starts stage 0 (canary node-01).
    let (status, body) = server
        .send(
            "POST",
            "/api/v2/updates/rollouts/plan-01/advance",
            auth,
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK.as_u16());
    let started: UpdatePlan = serde_json::from_slice(&body).expect("decode started plan");
    assert_eq!(started.status, UpdatePlanStatus::Running);
    assert_eq!(started.targets[0].state, UpdateTargetState::Running);

    let canary_ok = encode_json(&json!({
        "outcomes": [{"asset_id": "node-01", "state": "succeeded", "summary": "patched"}]
    }));
    let (status, body) = server
        .send(
            "POST",
            "/api/v2/updates/rollouts/plan-01/advance",
            auth,
            Some(&canary_ok),
        )
        .await;
    assert_eq!(status, StatusCode::OK.as_u16());
    let after_canary: UpdatePlan = serde_json::from_slice(&body).expect("decode canary complete");
    assert_eq!(after_canary.targets[0].state, UpdateTargetState::Succeeded);

    let stage1_batch = encode_json(&json!({
        "outcomes": [
            {"asset_id": "node-02", "state": "succeeded", "summary": "patched"},
            {"asset_id": "node-03", "state": "succeeded", "summary": "patched"}
        ]
    }));
    let (status, body) = server
        .send(
            "POST",
            "/api/v2/updates/rollouts/plan-01/advance",
            auth,
            Some(&stage1_batch),
        )
        .await;
    assert_eq!(status, StatusCode::OK.as_u16());
    let done: UpdatePlan = serde_json::from_slice(&body).expect("decode finished plan");
    assert_eq!(done.status, UpdatePlanStatus::Succeeded);

    // A real rollout does not start while its device is away.
    let real = encode_json(&json!({
        "plan_id": "plan-02",
        "name": "Security patches",
        "strategy": "all_at_once",
        "target_assets": ["node-01"],
        "batch_size": 1,
        "failure_threshold": 1
    }));
    let path = "/api/v2/updates/rollouts";
    server.send("POST", path, auth, Some(&real)).await;
    let path = "/api/v2/updates/rollouts/plan-02/advance";
    let (status, _) = server.send("POST", path, auth, None).await;
    assert_eq!(status, StatusCode::CONFLICT.as_u16());

    let (status, _) = server
        .send(
            "POST",
            "/api/v2/updates/rollouts/missing/advance",
            auth,
            None,
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND.as_u16());
}
