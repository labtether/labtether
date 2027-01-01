//! What an API key may save or call must not reach further than what it may do directly.

use std::time::Duration;

use futures_util::SinkExt;
use http::{Method, StatusCode};
use labtether_hub_db::unix_now;
use labtether_hub_server::TestHub;
use labtether_hub_server::ws_broker::{BrokerFrame, CommandReply};
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;

use crate::device_enrollment::come_back;
use crate::group_targets::heartbeat;
use crate::http_calls::call;

const HUB_TOKEN: &str = "hub-api-token";
const SHARED: &str = "shared-agent-token";
const SCHEDULES: &str = "/api/v2/schedules";
const ACTIONS: &str = "/api/v2/actions";
const ROLLOUTS: &str = "/api/v2/updates/rollouts";

async fn key(hub: &TestHub, scopes: &[&str]) -> String {
    let body = json!({"name": "script", "role": "operator", "scopes": scopes});
    let made = post(hub, HUB_TOKEN, "/api/v2/api-keys", body).await;
    assert_eq!(made.0, StatusCode::CREATED, "{}", made.1);
    made.1["secret"].as_str().expect("secret").to_owned()
}

async fn post(hub: &TestHub, token: &str, path: &str, body: Value) -> (StatusCode, Value) {
    call(hub, token, Method::POST, path, Some(body)).await
}

async fn audit(hub: &TestHub) -> String {
    let (_, entries) = call(hub, HUB_TOKEN, Method::GET, "/api/v2/audit", None).await;
    entries.to_string()
}

/// Risk: a key without `shell:run` or `actions:run` saves a schedule or an action that runs
/// its command on every device.
#[tokio::test]
async fn saving_a_command_needs_the_scope_to_run_it() {
    let hub = TestHub::start(HUB_TOKEN, SHARED).await;
    assert_eq!(heartbeat(&hub, "nas01", "nas01").await.0, StatusCode::OK);
    let writes = key(&hub, &["schedules:write", "actions:write"]).await;
    let schedule = |enabled: bool| {
        json!({"name": "Nightly", "cron_expr": "0 3 * * *", "command": "df -h",
            "targets": ["nas01"], "enabled": enabled})
    };
    let action = json!({"name": "Disk use",
        "steps": [{"name": "df", "target": "nas01", "command": "df -h"}]});
    let wants = "This API key does not have the scope shell:run.";
    for (path, body) in [(SCHEDULES, schedule(false)), (ACTIONS, action.clone())] {
        let (status, refused) = post(&hub, &writes, path, body).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{path}: {refused}");
        assert_eq!(refused["error"], wants);
    }

    let (status, saved) = post(&hub, HUB_TOKEN, ACTIONS, action.clone()).await;
    assert_eq!(status, StatusCode::CREATED, "{saved}");
    let by_action = json!({"name": "Nightly", "cron_expr": "0 3 * * *",
        "action_id": saved["id"], "enabled": false});
    let (status, refused) = post(&hub, &writes, SCHEDULES, by_action).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{refused}");

    // With the scope to run commands a schedule can be saved, but not turned on.
    let shell = key(&hub, &["schedules:write", "actions:write", "shell:run"]).await;
    let (status, _) = post(&hub, &shell, ACTIONS, action).await;
    assert_eq!(status, StatusCode::CREATED);
    let (status, _) = post(&hub, &shell, SCHEDULES, schedule(true)).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, saved) = post(&hub, &shell, SCHEDULES, schedule(false)).await;
    assert_eq!(status, StatusCode::CREATED, "{saved}");
    let id = saved["id"].as_str().expect("id");
    let enable = format!("{SCHEDULES}/{id}/enable");
    let (status, _) = post(&hub, &shell, &enable, json!({})).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = post(&hub, HUB_TOKEN, &enable, json!({})).await;
    assert_eq!(status, StatusCode::OK);
    let disable = format!("{SCHEDULES}/{id}/disable");
    let (status, off) = post(&hub, &writes, &disable, json!({})).await;
    assert_eq!((status, &off["enabled"]), (StatusCode::OK, &json!(false)));
}

/// Risk: a viewer reads in a list what a failed command printed, which can be a password, or
/// the audit log keeps it, or the person who ran it does not see it.
#[tokio::test]
async fn a_viewer_does_not_read_what_a_command_printed() {
    let hub = TestHub::start(HUB_TOKEN, SHARED).await;
    assert_eq!(heartbeat(&hub, "nas01", "nas01").await.0, StatusCode::OK);
    let (outbound, mut commands) = mpsc::channel(8);
    let agents = std::sync::Arc::clone(hub.state.ws().agents());
    let joined = agents.register_session("nas01", "linux", Vec::new(), outbound);
    joined.expect("join");
    let device = tokio::spawn(async move {
        while let Some(frame) = commands.recv().await {
            let BrokerFrame::Command { request_id, .. } = frame else {
                continue;
            };
            let reply = CommandReply {
                status: "error".to_owned(),
                output: "login failed with hunter2".to_owned(),
                exit_code: Some(1),
            };
            assert!(agents.resolve_reply(&request_id, reply));
        }
    });
    let action = json!({"name": "Backup",
        "steps": [{"name": "copy", "target": "nas01", "command": "backup"}]});
    let schedule = json!({"name": "Nightly", "cron_expr": "0 3 * * *", "command": "backup",
        "targets": ["nas01"], "enabled": false});
    let viewer = json!({"name": "wall", "role": "viewer",
        "scopes": ["actions:read", "schedules:read"]});
    let (_, viewer) = post(&hub, HUB_TOKEN, "/api/v2/api-keys", viewer).await;
    let viewer = viewer["secret"].as_str().expect("secret");
    let operator = key(&hub, &["actions:read", "schedules:read"]).await;
    for (path, body) in [(ACTIONS, action), (SCHEDULES, schedule)] {
        let (_, saved) = post(&hub, HUB_TOKEN, path, body).await;
        let run = format!("{path}/{}/run", saved["id"].as_str().expect("id"));
        let (_, ran) = post(&hub, HUB_TOKEN, &run, json!({})).await;
        let step = &ran["steps"][0];
        assert_eq!(step["exit_code"], 1, "{path}: {ran}");
        assert_eq!(step["output"], "login failed with hunter2", "{path}: {ran}");
        let error = "Exit code 1 on nas01: login failed with hunter2.";
        assert_eq!(step["error"], error, "{path}: {ran}");
        for (reader, reads) in [(operator.as_str(), true), (viewer, false)] {
            let (status, list) = call(&hub, reader, Method::GET, path, None).await;
            assert_eq!(status, StatusCode::OK, "{path}: {list}");
            assert_eq!(list[0]["last_run_status"], "failed", "{path}: {list}");
            assert_eq!(
                list.to_string().contains("hunter2"),
                reads,
                "{path}: {list}"
            );
        }
    }
    let kept = audit(&hub).await;
    assert!(kept.contains("Exit code 1 on nas01."), "{kept}");
    assert!(!kept.contains("hunter2"), "{kept}");
    device.abort();
}

/// Risk: a key with only `hub:write` reads devices and alerts, or acknowledges an alert
/// without a trace.
#[tokio::test]
async fn mcp_tools_need_the_scope_of_their_data() {
    let hub = TestHub::start(HUB_TOKEN, SHARED).await;
    let beat = json!({"asset_id": "nas01", "type": "host", "name": "nas01", "source": "agent",
        "status": "degraded", "platform": "linux"});
    let (status, _) = post(&hub, SHARED, "/api/v2/agents/heartbeat", beat).await;
    assert_eq!(status, StatusCode::OK);

    let use_tool = async |token: &str, name: &str| {
        let body = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": {"name": name, "arguments": {"asset_id": "nas01"}}});
        post(&hub, token, "/api/v2/mcp", body).await.1
    };
    let only_mcp = key(&hub, &["hub:write"]).await;
    let reads = key(&hub, &["hub:write", "assets:read", "alerts:read"]).await;
    let writes = key(&hub, &["hub:write", "alerts:write"]).await;
    for (tool, allowed) in [
        ("list_nodes", &reads),
        ("list_alerts", &reads),
        ("export_snapshot_summary", &reads),
        ("acknowledge_alert", &writes),
    ] {
        let refused = use_tool(&only_mcp, tool).await;
        assert_eq!(refused["error"]["code"], -32001, "{tool}: {refused}");
        assert!(!audit(&hub).await.contains("alert.acknowledged"));
        let answer = use_tool(allowed, tool).await;
        assert_eq!(answer["result"]["isError"], false, "{tool}: {answer}");
    }
    let refused = use_tool(&reads, "acknowledge_alert").await;
    assert_eq!(refused["error"]["code"], -32001, "{refused}");
    assert!(audit(&hub).await.contains("alert.acknowledged"));

    // Read-only AI keys (`hub:read`) can call read tools while remaining blocked from writes.
    let read_only = key(&hub, &["hub:read", "assets:read", "alerts:read"]).await;
    for tool in ["list_nodes", "list_alerts", "export_snapshot_summary"] {
        let answer = use_tool(&read_only, tool).await;
        assert_eq!(
            answer["result"]["isError"], false,
            "hub:read {tool}: {answer}"
        );
    }
    let denied = use_tool(&read_only, "acknowledge_alert").await;
    assert_eq!(denied["error"]["code"], -32001, "hub:read ack: {denied}");
}

/// Risk: a command leaves no trace in the audit log, or the log keeps its password.
#[tokio::test]
async fn commands_are_in_the_audit_log_without_their_arguments() {
    let hub = TestHub::start(HUB_TOKEN, SHARED).await;
    let mut agent = come_back(&hub, SHARED, "nas01").await;
    let command = "TOKEN=s3cret-1 mysqldump --password=s3cret-2";
    let path = "/api/v2/agents/nas01/command";
    let asked = post(&hub, HUB_TOKEN, path, json!({"command": command}));
    let answers = async {
        let frame = agent.next().await.expect("command");
        let reply = json!({"kind": "reply", "request_id": frame["request_id"],
            "reply": {"status": "ok", "output": "", "exit_code": 0}});
        let sent = agent.socket.send(Message::text(reply.to_string())).await;
        sent.expect("reply");
    };
    let ((status, _), ()) = tokio::join!(asked, answers);
    assert_eq!(status, StatusCode::OK);
    let (status, _) = post(
        &hub,
        HUB_TOKEN,
        "/api/v2/agents/nas02/command",
        json!({"command": "sysop.users.password:demo:s3cret-3"}),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let log = audit(&hub).await;
    assert_eq!(log.matches("device.command").count(), 2, "{log}");
    assert!(log.contains("mysqldump") && log.contains("sysop.users.password"));
    assert!(!log.contains("s3cret"), "{log}");
}

/// Risk: a staged rollout, or a person on the page of a device, installs updates during a
/// maintenance window that blocks them.
#[tokio::test]
async fn updates_wait_for_the_maintenance_window() {
    let hub = TestHub::start(HUB_TOKEN, SHARED).await;
    let mut agent = come_back(&hub, SHARED, "nas01").await;
    assert_eq!(heartbeat(&hub, "nas01", "nas01").await.0, StatusCode::OK);
    let group = json!({"name": "Storage", "asset_ids": ["nas01"]});
    let (_, group) = post(&hub, HUB_TOKEN, "/api/v2/groups", group).await;
    let now = unix_now();
    let window = json!({"name": "Copy", "start_unix": now - 60, "end_unix": now + 600,
        "block_updates": true});
    let path = format!(
        "/api/v2/groups/{}/maintenance",
        group["id"].as_str().expect("id")
    );
    let (status, answer) = post(&hub, HUB_TOKEN, &path, window).await;
    assert!(status.is_success(), "{answer}");

    let plan = json!({"plan_id": "plan-1", "name": "December", "strategy": "all_at_once",
        "target_assets": ["nas01"], "batch_size": 1, "failure_threshold": 1,
        "scopes": ["packages"]});
    let (status, answer) = post(&hub, HUB_TOKEN, ROLLOUTS, plan).await;
    assert_eq!(status, StatusCode::CREATED, "{answer}");
    let advance = format!("{ROLLOUTS}/plan-1/advance");
    let (status, refused) = post(&hub, HUB_TOKEN, &advance, json!({})).await;
    assert_eq!(status, StatusCode::CONFLICT, "{refused}");
    assert_eq!(
        refused["error"],
        "A maintenance window on Storage blocks this."
    );
    let update = json!({"packages": ["curl"]});
    for action in ["update", "install"] {
        let path = format!("/api/v2/assets/nas01/packages/{action}");
        let (status, answer) = post(&hub, HUB_TOKEN, &path, update.clone()).await;
        assert_eq!(status, StatusCode::CONFLICT, "{answer}");
        assert_eq!(answer["error"], refused["error"]);
    }
    let quiet = tokio::time::timeout(Duration::from_millis(300), agent.next()).await;
    assert!(quiet.is_err(), "nothing was sent: {quiet:?}");
    assert!(audit(&hub).await.contains("rollout.create"));
}
