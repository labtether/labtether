//! Changing and deleting a group, together with what is saved for it.

use http::{Method, StatusCode};
use labtether_client_core::hub_calls::GroupEdit;
use labtether_client_core::{ClientError, HubClient};
use labtether_hub_server::TestHub;
use serde_json::{Value, json};

use crate::device_enrollment::come_back;
use crate::group_targets::{HUB_TOKEN, SHARED, answer_command, heartbeat, post};
use crate::http_calls::call;

const GROUPS: &str = "/api/v2/groups";

async fn get(hub: &TestHub, path: &str) -> Value {
    let (status, answer) = call(hub, HUB_TOKEN, Method::GET, path, None).await;
    assert_eq!(status, StatusCode::OK, "{path}: {answer}");
    answer
}

async fn patch(hub: &TestHub, group: &Value, change: Value) -> (StatusCode, Value) {
    let path = format!("{GROUPS}/{}", group["id"].as_str().expect("id"));
    let mut body = change;
    if body.get("version").is_none() {
        body["version"] = group["version"].clone();
    }
    call(hub, HUB_TOKEN, Method::PATCH, &path, Some(body)).await
}

async fn delete(hub: &TestHub, path: &str, id: &Value) -> (StatusCode, Value) {
    let path = format!("{path}/{}", id.as_str().expect("id"));
    call(hub, HUB_TOKEN, Method::DELETE, &path, None).await
}

/// A Hub with the devices nas01 and nas02, and the group web with nas01.
async fn hub_with_group() -> (TestHub, Value) {
    let hub = TestHub::start(HUB_TOKEN, SHARED).await;
    for id in ["nas01", "nas02"] {
        assert_eq!(heartbeat(&hub, id, id).await.0, StatusCode::OK);
    }
    let body = json!({"name": "web", "description": "Front", "asset_ids": ["nas01"]});
    let (status, group) = post(&hub, GROUPS, body).await;
    assert_eq!(status, StatusCode::CREATED, "{group}");
    (hub, group)
}

fn schedule(target: &str) -> Value {
    json!({"name": "Check", "cron_expr": "0 3 * * *", "command": "uptime",
        "targets": [target], "enabled": false})
}

/// Risk: a change that must be refused is stored, or a refused one changes half of the group.
#[tokio::test]
async fn a_group_change_that_is_not_possible_changes_nothing() {
    let (hub, group) = hub_with_group().await;
    let (_, other) = post(&hub, GROUPS, json!({"name": "db"})).await;
    let other_id = other["id"].as_str().expect("id");
    let before = get(&hub, GROUPS).await;
    for (change, expected) in [
        (json!({"name": "NAS02"}), StatusCode::CONFLICT),
        (json!({"name": "DB"}), StatusCode::CONFLICT),
        (json!({"name": other_id}), StatusCode::CONFLICT),
        (json!({"name": " "}), StatusCode::BAD_REQUEST),
        (
            json!({"description": "New", "asset_ids": ["nas01", "nas09"]}),
            StatusCode::BAD_REQUEST,
        ),
        (json!({"asset_id": "nas02"}), StatusCode::BAD_REQUEST),
        (
            json!({"version": "", "description": "New"}),
            StatusCode::BAD_REQUEST,
        ),
    ] {
        let (status, answer) = patch(&hub, &group, change.clone()).await;
        assert_eq!(status, expected, "{change}: {answer}");
    }
    let (_, unknown) = patch(&hub, &group, json!({"asset_ids": ["nas09"]})).await;
    assert_eq!(unknown["error"], "There is no device nas09 on this Hub.");
    assert_eq!(get(&hub, GROUPS).await, before);

    let key = json!({"name": "Reader", "role": "operator", "scopes": ["groups:read"]});
    let (_, key) = post(&hub, "/api/v2/api-keys", key).await;
    let key = key["secret"].as_str().expect("secret");
    let path = format!("{GROUPS}/{}", group["id"].as_str().expect("id"));
    for method in [Method::PATCH, Method::DELETE] {
        let (status, _) = call(&hub, key, method, &path, Some(json!({}))).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
    }
}

/// Risk: two people change the same group and one change disappears without a word.
#[tokio::test]
async fn of_two_changes_at_once_the_second_is_told_to_load_the_group_again() {
    let (hub, group) = hub_with_group().await;
    let client = HubClient::new(&hub.base_url(), Some(HUB_TOKEN.to_owned())).expect("client");
    let id = group["id"].as_str().expect("id");
    let edit = |description: &str| GroupEdit {
        version: group["version"].as_str().expect("version").to_owned(),
        description: Some(description.to_owned()),
        ..GroupEdit::default()
    };
    let (first, second) = (edit("One"), edit("Two"));
    let answers = tokio::join!(
        client.update_group(id, &first),
        client.update_group(id, &second)
    );
    let (saved, refused) = match answers {
        (Ok(saved), Err(refused)) | (Err(refused), Ok(saved)) => (saved, refused),
        other => panic!("one of them must be refused: {other:?}"),
    };
    assert!(
        matches!(&refused, ClientError::HttpStatus { status: 409, .. }),
        "{refused}"
    );
    let now = &get(&hub, GROUPS).await[0];
    assert_eq!(now["description"], json!(saved.description));
    assert_eq!(now["name"], "web", "left out stays as it is");
    assert_eq!(now["asset_ids"], json!(["nas01"]));

    let next = GroupEdit {
        version: saved.version,
        asset_ids: Some(vec!["nas02".to_owned()]),
        ..GroupEdit::default()
    };
    let saved = client.update_group(id, &next).await.expect("new version");
    assert_eq!(saved.asset_ids, ["nas02"]);
}

/// Risk: after a group got another name, its schedules do nothing, or a device that takes the
/// old name gets their commands.
#[tokio::test]
async fn a_renamed_group_keeps_its_schedules_and_its_old_name_leads_nowhere() {
    let (hub, group) = hub_with_group().await;
    let (_, saved) = post(&hub, "/api/v2/schedules", schedule("web")).await;
    let action = json!({"name": "Patch", "description": "", "steps": [
        {"name": "One", "target": "WEB", "command": "uptime"},
        {"name": "Two", "target": "nas02", "command": "uptime"}]});
    let (status, _) = post(&hub, "/api/v2/actions", action).await;
    assert_eq!(status, StatusCode::CREATED);
    let plan = json!({"name": "OS", "targets": ["web"], "scopes": ["os"]});
    let (status, _) = post(&hub, "/api/v2/updates/plans", plan).await;
    assert_eq!(status, StatusCode::CREATED);

    let (status, group) = patch(&hub, &group, json!({"name": "Web tier"})).await;
    assert_eq!(status, StatusCode::OK, "{group}");
    assert_eq!(group["slug"], "web-tier");
    let targets = |list: Value| list[0]["targets"].clone();
    assert_eq!(
        targets(get(&hub, "/api/v2/schedules").await),
        json!(["Web tier"])
    );
    assert_eq!(
        targets(get(&hub, "/api/v2/actions").await),
        json!(["Web tier", "nas02"])
    );
    assert_eq!(
        targets(get(&hub, "/api/v2/updates/plans").await),
        json!(["Web tier"])
    );

    // The old name is free, the new one is not.
    assert_eq!(heartbeat(&hub, "nas02", "web").await.0, StatusCode::OK);
    let (status, _) = heartbeat(&hub, "nas03", "web tier").await;
    assert_eq!(status, StatusCode::CONFLICT);
    let mut right = come_back(&hub, SHARED, "nas01").await;
    let mut wrong = come_back(&hub, SHARED, "nas02").await;
    let run = format!(
        "/api/v2/schedules/{}/run",
        saved["id"].as_str().expect("id")
    );
    let (run, asked, other) = tokio::join!(
        post(&hub, &run, json!({})),
        answer_command(&mut right),
        answer_command(&mut wrong)
    );
    assert_eq!(run.1["status"], "succeeded", "{}", run.1);
    assert_eq!(asked.as_deref(), Some("uptime"));
    assert_eq!(other, None, "the device called web gets nothing");
}

/// Risk: a schedule, action or plan runs against a group that is gone, or a device takes the
/// id of a deleted group and gets its commands.
#[tokio::test]
async fn a_group_is_deleted_only_when_nothing_uses_it() {
    let (hub, group) = hub_with_group().await;
    let id = group["id"].as_str().expect("id").to_owned();
    let window = json!({"name": "Move", "start_unix": 1, "end_unix": 4_000_000_000_i64});
    let maintenance = format!("{GROUPS}/{id}/maintenance");
    let (status, _) = post(&hub, &maintenance, window.clone()).await;
    assert_eq!(status, StatusCode::CREATED);
    let in_maintenance = || {
        let groups = hub.state.groups().read().expect("groups");
        groups
            .is_in_maintenance("nas01", 1_800_000_000)
            .in_maintenance
    };
    assert!(in_maintenance());

    let (_, by_name) = post(&hub, "/api/v2/schedules", schedule("Web")).await;
    let plan = json!({"name": "OS", "targets": [id], "scopes": ["os"]});
    let (_, plan) = post(&hub, "/api/v2/updates/plans", plan).await;
    let silence = json!({"asset_id": id, "reason": "Moving house", "duration_seconds": 600});
    let (_, silence) = post(&hub, "/api/v2/alerts/silences", silence).await;
    let (status, refused) = delete(&hub, GROUPS, &group["id"]).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(refused["code"], "group_in_use");
    assert_eq!(
        refused["error"],
        "web is still used by schedule Check, update plan OS, alert silence Moving house. Delete those first."
    );
    assert_eq!(get(&hub, GROUPS).await[0]["name"], "web");

    for (path, used) in [
        ("/api/v2/schedules", &by_name),
        ("/api/v2/updates/plans", &plan),
        ("/api/v2/alerts/silences", &silence),
    ] {
        let (status, answer) = delete(&hub, path, &used["id"]).await;
        assert!(status.is_success(), "{path}: {answer}");
    }
    let (status, answer) = delete(&hub, GROUPS, &group["id"]).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{answer}");
    assert_eq!(get(&hub, GROUPS).await, json!([]));
    assert!(!in_maintenance(), "its maintenance ended");
    let nodes = get(&hub, "/api/v2/nodes").await;
    assert_eq!(nodes.as_array().map(Vec::len), Some(2), "devices stay");

    for (status, expected) in [
        (delete(&hub, GROUPS, &group["id"]).await.0, 404),
        (patch(&hub, &group, json!({"name": "x"})).await.0, 404),
        (post(&hub, &maintenance, window).await.0, 404),
        (post(&hub, "/api/v2/schedules", schedule(&id)).await.0, 400),
        (heartbeat(&hub, &id, "nas03").await.0, 409),
        (heartbeat(&hub, "nas03", &id.to_uppercase()).await.0, 409),
        (heartbeat(&hub, "web", "web").await.0, 200),
    ] {
        assert_eq!(status.as_u16(), expected);
    }
    let audit = get(&hub, "/api/v2/audit").await.to_string();
    assert!(audit.contains("group.delete"), "{audit}");
}
