//! Incidents over HTTP: who may do what, two people at once, the timeline and the news.

use http::{Method, StatusCode};
use labtether_hub_db::{StoredAlert, StoredAsset, unix_now};
use labtether_hub_server::TestHub;
use labtether_hub_server::incidents::IncidentChange;
use serde_json::{Value, json};

use crate::http_calls::call;

const HUB_TOKEN: &str = "hub-api-token";
const PASSWORD: &str = "correct horse 42";
const INCIDENTS: &str = "/api/v2/incidents";

pub async fn person(hub: &TestHub, name: &str, role: &str) -> String {
    let user = json!({"username": name, "password": PASSWORD, "role": role});
    let (status, answer) = call(hub, HUB_TOKEN, Method::POST, "/api/v2/users", Some(user)).await;
    assert_eq!(status, StatusCode::CREATED, "{answer}");
    let sign_in = json!({"username": name, "password": PASSWORD});
    let (_, session) = call(hub, "", Method::POST, "/api/v2/auth/login", Some(sign_in)).await;
    session["token"].as_str().expect("session").to_owned()
}

async fn device_offline(hub: &TestHub, id: &str, since: i64) {
    let store = hub.state.store();
    let asset = StoredAsset {
        asset_id: id.to_owned(),
        name: id.to_owned(),
        status: "offline".to_owned(),
        ..StoredAsset::default()
    };
    store.upsert_asset(asset).await.expect("asset");
    let alert = StoredAlert {
        asset_id: id.to_owned(),
        summary: "Offline, no heartbeat for 2 minutes".to_owned(),
        active: true,
        updated_unix: since,
        started_unix: Some(since),
        ..StoredAlert::default()
    };
    store.upsert_alert(alert).await.expect("alert");
}

/// Risk: the second of two people overwrites what the first one saved without knowing it, or a
/// viewer changes an incident.
#[tokio::test]
async fn two_people_cannot_overwrite_each_other() {
    let hub = TestHub::start(HUB_TOKEN, "shared").await;
    let alice = person(&hub, "alice", "admin").await;
    let bob = person(&hub, "bob", "operator").await;
    let carol = person(&hub, "carol", "viewer").await;
    let new = json!({"title": "Slow backups", "severity": "low"});
    let (status, _) = call(&hub, &carol, Method::POST, INCIDENTS, Some(new.clone())).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, made) = call(&hub, &alice, Method::POST, INCIDENTS, Some(new)).await;
    assert_eq!(status, StatusCode::CREATED, "{made}");
    assert_eq!(made["created_by"], "alice");
    let path = format!("{INCIDENTS}/{}", made["id"].as_str().expect("id"));

    let edit = |token: String, body: Value| {
        let (hub, path) = (&hub, path.clone());
        async move { call(hub, &token, Method::PATCH, &path, Some(body)).await }
    };
    let note = json!({"text": "The pool is full."});
    let notes = format!("{path}/notes");
    let (status, _) = call(&hub, &bob, Method::POST, &notes, Some(note)).await;
    assert_eq!(status, StatusCode::OK);
    // A note is no reason to refuse what somebody else writes.
    let cause = json!({"revision": made["revision"], "root_cause": "Full pool"});
    let (status, saved) = edit(alice.clone(), cause).await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    let late = json!({"revision": made["revision"], "root_cause": "Broken switch"});
    let (status, refused) = edit(bob.clone(), late).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(refused["code"], "incident_changed");
    let (status, _) = edit(carol.clone(), json!({"status": "resolved"})).await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    let (status, taken) = edit(bob.clone(), json!({"assigned_to_me": true})).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(taken["assignee"], "bob");
    assert_eq!(taken["status"], "investigating");
    let (_, read) = call(&hub, &carol, Method::GET, &path, None).await;
    assert_eq!(read["root_cause"], "Full pool");
    let words: Vec<(&str, &str)> = read["timeline"]
        .as_array()
        .expect("timeline")
        .iter()
        .map(|event| {
            let word = |key: &str| event[key].as_str().unwrap_or_default();
            (word("actor"), word("kind"))
        })
        .collect();
    let expected = [
        ("alice", "opened"),
        ("bob", "note"),
        ("alice", "reviewed"),
        ("bob", "taken"),
    ];
    assert_eq!(words, expected);
    // The audit log says who, and does not repeat what they wrote.
    let (_, audit) = call(&hub, HUB_TOKEN, Method::GET, "/api/v2/audit", None).await;
    let audit = audit.to_string();
    assert!(audit.contains("incident.review") && audit.contains("incident.take"));
    assert!(!audit.contains("Full pool") && !audit.contains("pool is full"));
}

/// Risk: the incident of failed devices lacks what was done to them, or shows it to a key that
/// may not read the audit log, or nobody hears about the incident.
#[tokio::test]
async fn alerts_open_an_incident_with_the_work_on_its_devices() {
    let hub = TestHub::start(HUB_TOKEN, "shared").await;
    let mut news = hub.state.incidents().subscribe();
    let now = unix_now();
    for id in ["nas01", "nas02", "printer"] {
        device_offline(&hub, id, now - if id == "printer" { 3_600 } else { 90 }).await;
    }
    let group = json!({"name": "Rack 1", "asset_ids": ["nas01", "nas02"]});
    let (status, _) = call(&hub, HUB_TOKEN, Method::POST, "/api/v2/groups", Some(group)).await;
    assert_eq!(status, StatusCode::CREATED);
    let ack = "/api/v2/alerts/printer/ack";
    call(&hub, HUB_TOKEN, Method::POST, ack, Some(json!({}))).await;

    hub.state.incidents().look(now).await.expect("look");
    hub.state.incidents().look(now + 10).await.expect("look");
    let first = news.try_recv().expect("news");
    assert_eq!(first.change, IncidentChange::Opened);
    assert_eq!(first.incident.title, "nas01 and nas02 offline");
    assert!(news.try_recv().is_err(), "nothing else changed");

    let ack = "/api/v2/alerts/nas01/ack";
    call(&hub, HUB_TOKEN, Method::POST, ack, Some(json!({}))).await;
    let path = format!("{INCIDENTS}/{}", first.incident.id);
    let (_, all) = call(&hub, HUB_TOKEN, Method::GET, &path, None).await;
    assert_eq!(all["active_alerts"], 2);
    let acknowledged = |details: &Value| details.to_string().contains("alert.acknowledged");
    assert!(acknowledged(&all), "{all}");

    let limited = json!({"name": "wall", "role": "viewer", "scopes": ["incidents:read"]});
    let keys = "/api/v2/api-keys";
    let (_, key) = call(&hub, HUB_TOKEN, Method::POST, keys, Some(limited)).await;
    let key = key["secret"].as_str().expect("key");
    let (status, seen) = call(&hub, key, Method::GET, &path, None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(!acknowledged(&seen), "{seen}");
}
