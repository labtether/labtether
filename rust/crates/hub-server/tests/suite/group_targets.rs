//! A device cannot take the place of a group, or of another device, by using its name.

use std::time::Duration;

use futures_util::SinkExt;
use http::{Method, StatusCode};
use labtether_hub_server::TestHub;
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::Message;

use crate::device_enrollment::{Agent, come_back};
use crate::http_calls::call;

pub const HUB_TOKEN: &str = "hub-api-token";
pub const SHARED: &str = "shared-agent-token";

pub async fn post(hub: &TestHub, path: &str, body: Value) -> (StatusCode, Value) {
    call(hub, HUB_TOKEN, Method::POST, path, Some(body)).await
}

fn beat(asset_id: &str, name: &str) -> Value {
    json!({"asset_id": asset_id, "type": "host", "name": name, "source": "agent",
        "status": "online", "platform": "linux", "capabilities": []})
}

pub async fn heartbeat(hub: &TestHub, asset_id: &str, name: &str) -> (StatusCode, Value) {
    let path = "/api/v2/agents/heartbeat";
    call(hub, SHARED, Method::POST, path, Some(beat(asset_id, name))).await
}

/// Answers the next command. `None` when the Hub sent none.
pub async fn answer_command(agent: &mut Agent) -> Option<String> {
    let frame = tokio::time::timeout(Duration::from_millis(500), agent.next()).await;
    let frame = frame.ok().flatten()?;
    let reply = json!({"kind": "reply", "request_id": frame["request_id"],
        "reply": {"status": "ok", "output": "", "exit_code": 0}});
    let sent = agent.socket.send(Message::text(reply.to_string())).await;
    sent.expect("reply");
    Some(frame["command"]["command"].as_str()?.to_owned())
}

/// Risk: a device with the shared token calls itself like a group, or like another device,
/// and gets the commands that a saved schedule or action sends there.
#[tokio::test]
async fn a_device_name_never_redirects_a_saved_target() {
    let hub = TestHub::start(HUB_TOKEN, SHARED).await;
    for (id, name) in [("nas01", "Backup box"), ("nas02", "nas02")] {
        assert_eq!(heartbeat(&hub, id, name).await.0, StatusCode::OK);
    }
    let group = json!({"name": "web", "asset_ids": ["nas01"]});
    let (status, group) = post(&hub, "/api/v2/groups", group).await;
    assert_eq!(status, StatusCode::CREATED, "{group}");
    for taken in ["nas02", "backup box", "WEB"] {
        let body = json!({"name": taken, "asset_ids": []});
        let (status, refused) = post(&hub, "/api/v2/groups", body).await;
        assert_eq!(status, StatusCode::CONFLICT, "{taken}: {refused}");
    }

    let schedule = |target: &str| {
        json!({"name": "Check", "cron_expr": "0 3 * * *", "command": "uptime",
            "targets": [target], "enabled": false})
    };
    let (_, for_group) = post(&hub, "/api/v2/schedules", schedule("web")).await;
    assert_eq!(for_group["targets"], json!(["web"]));
    let (_, for_device) = post(&hub, "/api/v2/schedules", schedule("Backup box")).await;
    assert_eq!(for_device["targets"], json!(["nas01"]), "saved by its id");

    // A device that the Hub knows already takes both names.
    assert_eq!(heartbeat(&hub, "nas01", "nas01").await.0, StatusCode::OK);
    for name in ["Backup box", "web"] {
        assert_eq!(heartbeat(&hub, "nas02", name).await.0, StatusCode::OK);
        for saved in [&for_group, &for_device] {
            let mut right = come_back(&hub, SHARED, "nas01").await;
            let mut wrong = come_back(&hub, SHARED, "nas02").await;
            let id = saved["id"].as_str().expect("id");
            let path = format!("/api/v2/schedules/{id}/run");
            let (run, asked, other) = tokio::join!(
                post(&hub, &path, json!({})),
                answer_command(&mut right),
                answer_command(&mut wrong)
            );
            assert_eq!(run.1["status"], "succeeded", "{}", run.1);
            assert_eq!(asked.as_deref(), Some("uptime"));
            assert_eq!(other, None, "nas02 called {name} gets nothing");
        }
    }
}

/// Risk: a target that means nothing is saved, and a device that joins later under that name
/// gets the commands.
#[tokio::test]
async fn a_target_that_means_no_device_is_not_saved() {
    let hub = TestHub::start(HUB_TOKEN, SHARED).await;
    assert_eq!(heartbeat(&hub, "nas01", "nas01").await.0, StatusCode::OK);
    let known_and_not = ["nas01", "nas09"];
    let step = |target| json!({"name": "One", "target": target, "command": "uptime"});
    for (path, body) in [
        (
            "/api/v2/schedules",
            json!({"name": "Check", "cron_expr": "0 3 * * *", "command": "uptime",
                "targets": known_and_not, "enabled": false}),
        ),
        (
            "/api/v2/actions",
            json!({"name": "Check", "steps": known_and_not.map(step)}),
        ),
        (
            "/api/v2/updates/plans",
            json!({"name": "OS", "targets": known_and_not, "scopes": ["os"]}),
        ),
        (
            "/api/v2/groups",
            json!({"name": "web", "asset_ids": known_and_not}),
        ),
    ] {
        let (status, refused) = post(&hub, path, body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{path}: {refused}");
        let why = refused["error"].as_str().expect("error");
        assert!(
            why.contains("There is no device") && why.contains("nas09"),
            "{why}"
        );
        let (_, saved) = call(&hub, HUB_TOKEN, Method::GET, path, None).await;
        assert_eq!(saved, json!([]), "{path}");
    }
}

/// Risk: a new device joins under the id or the name of a group.
#[tokio::test]
async fn a_new_device_cannot_use_the_name_of_a_group() {
    let hub = TestHub::start(HUB_TOKEN, SHARED).await;
    let body = json!({"name": "Web Servers", "asset_ids": []});
    let (_, group) = post(&hub, "/api/v2/groups", body).await;
    let group_id = group["id"].as_str().expect("id").to_owned();
    let wanted =
        "A group is called Web Servers. Give this device another name, then connect it again.";

    for (id, name) in [
        ("web-servers", "nas03"),
        (group_id.as_str(), "nas03"),
        ("nas03", "web servers"),
    ] {
        let (status, refused) = heartbeat(&hub, id, name).await;
        assert_eq!(status, StatusCode::CONFLICT, "{id} {name}: {refused}");
        assert_eq!(refused["code"], "name_in_use");
        assert_eq!(refused["error"], wanted);
    }
    let (path, body) = ("/api/v2/agents/heartbeat", beat("web-servers", "nas03"));
    let (status, refused) = call(&hub, "ltd_made-up", Method::POST, path, Some(body)).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert!(
        !refused.to_string().contains("Web Servers"),
        "a made-up credential learns no group names"
    );

    let mut agent = Agent::connect(&hub, SHARED, "Web Servers")
        .await
        .expect("upgrade");
    let refused = agent.next().await.expect("error frame");
    assert_eq!(refused["code"], "name_in_use", "{refused}");

    let mut agent = come_back(&hub, SHARED, "nas03").await;
    let frame = json!({"kind": "heartbeat", "data": beat("nas03", "Web Servers")});
    let sent = agent.socket.send(Message::text(frame.to_string())).await;
    sent.expect("heartbeat");
    let refused = agent.next().await.expect("error frame");
    assert_eq!(refused["code"], "name_in_use", "{refused}");
    assert!(
        agent.next().await.is_none(),
        "the Hub closes the connection"
    );
    let (_, nodes) = call(&hub, HUB_TOKEN, Method::GET, "/api/v2/nodes", None).await;
    assert_eq!(nodes, json!([]));
}
