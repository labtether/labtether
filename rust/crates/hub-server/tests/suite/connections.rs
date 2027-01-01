//! An admin connects Proxmox VE and Portainer; what they have appears, and guests are controlled.

use http::{Method, StatusCode};
use labtether_hub_server::TestHub;
use labtether_hub_server::data_key::DataKey;
use labtether_pq_crypto::CertFingerprint;
use serde_json::{Value, json};

use crate::fake_docker::PLEX;
use crate::fake_servers::{FakeServer, PORTAINER_KEY, SECRET, TOKEN_ID};
use crate::http_calls::call;
use crate::pki::shared_test_pki;

const HUB_TOKEN: &str = "hub-api-token";
const CONNECTIONS: &str = "/api/v2/connections";
const TEST: &str = "/api/v2/connections/test";

async fn start() -> TestHub {
    let hub = TestHub::start(HUB_TOKEN, "agent-token").await;
    let key = data_encoding::BASE64.encode(&[7; 32]);
    hub.state.key().set(DataKey::parse(&key));
    hub
}

async fn send(hub: &TestHub, method: Method, path: &str, body: Value) -> (StatusCode, Value) {
    call(hub, HUB_TOKEN, method, path, Some(body)).await
}

async fn get(hub: &TestHub, path: &str) -> Value {
    let (status, answer) = call(hub, HUB_TOKEN, Method::GET, path, None).await;
    assert_eq!(status, StatusCode::OK, "{path}: {answer}");
    answer
}

fn proxmox(address: &str) -> Value {
    let ca = std::str::from_utf8(shared_test_pki().ca_pem()).expect("PEM");
    json!({"kind": "proxmox", "name": "Rack", "address": address, "token_id": TOKEN_ID,
        "secret": SECRET, "ca_cert_pem": ca})
}

async fn device(hub: &TestHub, name: &str) -> Value {
    let all = get(hub, "/api/v2/nodes").await;
    let mut all = all.as_array().expect("devices").iter();
    let found = all.find(|it| it["name"] == name);
    found.cloned().unwrap_or(Value::Null)
}

async fn guest(hub: &TestHub, name: &str, action: &str) -> (StatusCode, Value) {
    let id = device(hub, name).await["asset_id"].clone();
    let path = format!("/api/v2/guests/{}/{action}", id.as_str().expect("guest"));
    let (status, answer) = call(hub, HUB_TOKEN, Method::POST, &path, None).await;
    (status, answer["error"].clone())
}

/// Risk: a failed start looks like success, a guest that was stopped raises an alert or is
/// called offline, one is removed by hand and is back a minute later, or devices stay behind when
/// their connection is gone.
#[tokio::test]
async fn guests_of_a_connection_are_listed_and_controlled() {
    let pve = FakeServer::proxmox().await;
    let hub = start().await;
    let new = proxmox(&pve.address());
    let (status, tested) = send(&hub, Method::POST, TEST, new.clone()).await;
    assert_eq!(status, StatusCode::OK, "{tested}");
    assert_eq!(tested["found"], "Proxmox VE 9.1.4, 1 node, 2 guests");
    assert_eq!(
        get(&hub, CONNECTIONS).await,
        json!([]),
        "a test saves nothing"
    );

    let (status, added) = send(&hub, Method::POST, CONNECTIONS, new).await;
    assert_eq!(status, StatusCode::CREATED, "{added}");
    assert_eq!(device(&hub, "web01").await["status"], "online");
    assert_eq!(device(&hub, "dns01").await["status"], "stopped");
    let storage = get(&hub, "/api/v2/storage").await;
    assert_eq!(storage[0]["name"], "tank");
    assert_eq!(
        storage[0]["asset_id"],
        device(&hub, "pve01").await["asset_id"]
    );
    let edges = get(&hub, "/api/v2/edges").await;
    assert_eq!(edges.as_array().map(Vec::len), Some(2), "{edges}");

    let (status, error) = guest(&hub, "web01", "stop").await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{error}");
    assert_eq!(device(&hub, "web01").await["status"], "stopped");
    let (status, error) = guest(&hub, "dns01", "start").await;
    assert_eq!(status, StatusCode::BAD_GATEWAY);
    assert_eq!(error, "pve01: storage 'tank' is not online");
    assert_eq!(get(&hub, "/api/v2/alerts").await, json!([]));

    let path = format!("{CONNECTIONS}/{}", added["id"].as_str().expect("id"));
    pve.go_down().await;
    let (_, tested) = send(&hub, Method::POST, &format!("{path}/test"), json!({})).await;
    assert_eq!(tested["ok"], false, "{tested}");
    assert_eq!(device(&hub, "web01").await["status"], "unknown");
    assert_eq!(get(&hub, CONNECTIONS).await[0]["reachable"], false);

    let gone = device(&hub, "web01").await["asset_id"].clone();
    let gone = format!("/api/v2/assets/{}", gone.as_str().expect("guest"));
    let (status, refused) = call(&hub, HUB_TOKEN, Method::DELETE, &gone, None).await;
    assert_eq!(status, StatusCode::CONFLICT);
    let words = refused["error"].as_str().expect("words");
    let from = "web01 comes from the Proxmox VE connection Rack.";
    assert!(words.starts_with(from), "{words}");

    let (status, _) = call(&hub, HUB_TOKEN, Method::DELETE, &path, None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    for list in [
        CONNECTIONS,
        "/api/v2/nodes",
        "/api/v2/storage",
        "/api/v2/edges",
    ] {
        assert_eq!(get(&hub, list).await, json!([]), "{list}");
    }
    let audit = get(&hub, "/api/v2/audit").await.to_string();
    for action in ["connection.added", "connection.removed", "guest.stop"] {
        assert!(audit.contains(action), "{action}");
    }
    assert!(!audit.contains(SECRET));
}

/// Risk: the Hub hands out a saved token, sends it to an address that somebody else typed, or
/// to a server whose certificate nobody checked.
#[tokio::test]
async fn a_secret_goes_only_to_the_server_it_was_given_for() {
    let pve = FakeServer::proxmox().await;
    let other = FakeServer::proxmox().await;
    let hub = start().await;
    let mut unchecked = proxmox(&pve.address());
    unchecked["ca_cert_pem"] = Value::Null;
    let (_, tested) = send(&hub, Method::POST, TEST, unchecked.clone()).await;
    let shown = CertFingerprint::of(&shared_test_pki().server_certs()[0]).to_string();
    assert_eq!(tested["ok"], false);
    assert_eq!(tested["fingerprint"], shown.as_str(), "{tested}");
    let (status, _) = send(&hub, Method::POST, CONNECTIONS, unchecked.clone()).await;
    assert_eq!(status, StatusCode::BAD_GATEWAY);
    unchecked["fingerprint"] = "AB".repeat(32).into();
    let (status, _) = send(&hub, Method::POST, CONNECTIONS, unchecked.clone()).await;
    assert_eq!(status, StatusCode::BAD_GATEWAY);
    assert!(!pve.was_sent_a_credential());

    unchecked["fingerprint"] = shown.into();
    let (status, added) = send(&hub, Method::POST, CONNECTIONS, unchecked).await;
    assert_eq!(status, StatusCode::CREATED, "{added}");
    let listed = get(&hub, CONNECTIONS).await;
    assert!(!format!("{added}{listed}").contains(SECRET));

    let path = format!("{CONNECTIONS}/{}", added["id"].as_str().expect("id"));
    let moved = json!({"version": added["version"], "address": other.address()});
    let (status, refused) = send(&hub, Method::PATCH, &path, moved.clone()).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{refused}");
    assert_eq!(refused["field"], "secret");
    let _ = send(&hub, Method::POST, &format!("{path}/test"), moved).await;
    assert!(!other.was_sent_a_credential());

    let change = json!({"version": added["version"], "name": "Basement"});
    let (status, saved) = send(&hub, Method::PATCH, &path, change.clone()).await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    let (status, late) = send(&hub, Method::PATCH, &path, change).await;
    assert_eq!(
        (status, &late["code"]),
        (StatusCode::CONFLICT, &json!("changed"))
    );
}

/// Risk: somebody who is not an admin reads addresses, or makes the Hub connect to one, or a
/// viewer turns off a VM.
#[tokio::test]
async fn only_an_admin_connects_and_a_viewer_controls_nothing() {
    let pve = FakeServer::proxmox().await;
    let hub = start().await;
    let new = proxmox(&pve.address());
    let (_, added) = send(&hub, Method::POST, CONNECTIONS, new.clone()).await;
    let own = format!("{CONNECTIONS}/{}", added["id"].as_str().expect("id"));
    let mut keys = Vec::new();
    for (role, scopes) in [
        (
            "operator",
            json!(["connectors:write", "assets:read", "assets:run"]),
        ),
        ("viewer", json!(["assets:read"])),
    ] {
        let key = json!({"name": role, "role": role, "scopes": scopes});
        let (_, key) = send(&hub, Method::POST, "/api/v2/api-keys", key).await;
        keys.push(key["secret"].as_str().expect("secret").to_owned());
    }
    for (method, path) in [
        (Method::GET, CONNECTIONS),
        (Method::POST, CONNECTIONS),
        (Method::POST, TEST),
        (Method::PATCH, own.as_str()),
        (Method::DELETE, own.as_str()),
    ] {
        let (status, _) = call(&hub, &keys[0], method, path, Some(new.clone())).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{path}");
    }
    let id = device(&hub, "web01").await["asset_id"].clone();
    let stop = format!("/api/v2/guests/{}/stop", id.as_str().expect("id"));
    let (status, _) = call(&hub, &keys[1], Method::POST, &stop, None).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = call(&hub, &keys[0], Method::POST, &stop, None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
}

/// Risk: containers behind Portainer are not listed or not controlled, or an edge agent that is
/// away gets a made-up offline time.
#[tokio::test]
async fn containers_behind_portainer_are_listed_and_controlled() {
    let portainer = FakeServer::portainer().await;
    let hub = start().await;
    let ca = std::str::from_utf8(shared_test_pki().ca_pem()).expect("PEM");
    let new = json!({"kind": "portainer", "name": "Portainer", "address": portainer.address(),
        "secret": PORTAINER_KEY, "ca_cert_pem": ca});
    let (status, added) = send(&hub, Method::POST, CONNECTIONS, new).await;
    assert_eq!(status, StatusCode::CREATED, "{added}");
    assert_eq!(device(&hub, "docker01").await["status"], "online");
    let away = device(&hub, "edge01").await;
    assert_eq!(away["status"], "offline");
    assert_eq!(away["last_seen_unix"], 1_700_000_000);

    let plex = || async {
        let all = get(&hub, "/api/v2/containers").await;
        let mut all = all.as_array().expect("containers").iter();
        let found = all.find(|it| it["id"] == PLEX);
        found.expect("plex").clone()
    };
    let before = plex().await;
    assert_eq!(before["state"], "running", "{before}");
    let host = before["connector_id"].as_str().expect("connector");
    let stop = format!("/api/v2/connectors/docker/{host}/containers/{PLEX}/stop");
    let (status, answer) = call(&hub, HUB_TOKEN, Method::POST, &stop, None).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(plex().await["state"], "exited");
}

/// Risk: without an encryption key the Hub keeps a token that a restart loses, or in the open.
#[tokio::test]
async fn without_a_data_key_nothing_is_saved() {
    let pve = FakeServer::proxmox().await;
    let hub = TestHub::start(HUB_TOKEN, "agent-token").await;
    let (status, refused) = send(&hub, Method::POST, CONNECTIONS, proxmox(&pve.address())).await;
    assert_eq!(status, StatusCode::CONFLICT, "{refused}");
    assert_eq!(get(&hub, CONNECTIONS).await, json!([]));
}

/// Risk: a server that is starting or stopping closes the connection, and the Hub blames its
/// TLS settings.
#[tokio::test]
async fn a_server_that_hangs_up_gives_no_answer() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await;
    let listener = listener.expect("bind");
    let addr = listener.local_addr().expect("address");
    tokio::spawn(async move { while listener.accept().await.is_ok() {} });
    let hub = start().await;
    let address = format!("https://{addr}");
    let (_, tested) = send(&hub, Method::POST, TEST, proxmox(&address)).await;
    let why = tested["error"].as_str().unwrap_or_default();
    assert_eq!(why, "No answer from 127.0.0.1.", "{tested}");
}

/// Risk: two standalone Proxmox hosts that both use default node name `pve` and VMID `100`
/// collide on asset IDs, route guest actions to the wrong host, or lose each other's assets
/// when one connection is removed.
#[tokio::test]
async fn two_standalone_proxmox_hosts_with_same_node_and_vmid_do_not_collide() {
    let pve_a = FakeServer::proxmox_standalone("pve", 100, "vm100-a").await;
    let pve_b = FakeServer::proxmox_standalone("pve", 100, "vm100-b").await;
    let hub = start().await;

    let mut cfg_a = proxmox(&pve_a.address());
    cfg_a["name"] = json!("Rack A");
    let mut cfg_b = proxmox(&pve_b.address());
    cfg_b["name"] = json!("Rack B");

    let (status_a, added_a) = send(&hub, Method::POST, CONNECTIONS, cfg_a).await;
    assert_eq!(status_a, StatusCode::CREATED, "{added_a}");
    let (status_b, added_b) = send(&hub, Method::POST, CONNECTIONS, cfg_b).await;
    assert_eq!(status_b, StatusCode::CREATED, "{added_b}");

    let id_a = added_a["id"].as_str().expect("id a");
    let id_b = added_b["id"].as_str().expect("id b");
    assert_ne!(id_a, id_b);

    let nodes = get(&hub, "/api/v2/nodes").await;
    let nodes = nodes.as_array().expect("nodes");
    assert_eq!(
        nodes.len(),
        4,
        "two pve nodes + two VM 100 guests: {nodes:?}"
    );

    let vm_a_id = format!("proxmox:{id_a}:qemu:100");
    let vm_b_id = format!("proxmox:{id_b}:qemu:100");
    let node_a_id = format!("proxmox:{id_a}:node:pve");
    let node_b_id = format!("proxmox:{id_b}:node:pve");
    for expected in [&node_a_id, &node_b_id, &vm_a_id, &vm_b_id] {
        assert!(
            nodes
                .iter()
                .any(|item| item["asset_id"] == expected.as_str()),
            "missing {expected} in {nodes:?}"
        );
    }

    // Stopping VM 100 on Rack A must leave VM 100 on Rack B running.
    let (status, error) = call(
        &hub,
        HUB_TOKEN,
        Method::POST,
        &format!("/api/v2/guests/{vm_a_id}/stop"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{error}");
    assert_eq!(device(&hub, "vm100-a").await["status"], "stopped");
    assert_eq!(device(&hub, "vm100-b").await["status"], "online");

    let storage = get(&hub, "/api/v2/storage").await;
    assert_eq!(storage.as_array().map(Vec::len), Some(2), "{storage}");
    let edges = get(&hub, "/api/v2/edges").await;
    assert_eq!(edges.as_array().map(Vec::len), Some(2), "{edges}");

    // Removing Rack A removes only Rack A's node, guest, storage, and edge.
    let (status, _) = call(
        &hub,
        HUB_TOKEN,
        Method::DELETE,
        &format!("{CONNECTIONS}/{id_a}"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    let remaining = get(&hub, "/api/v2/nodes").await;
    let remaining_ids: Vec<&str> = remaining
        .as_array()
        .expect("nodes")
        .iter()
        .filter_map(|item| item["asset_id"].as_str())
        .collect();
    assert_eq!(remaining_ids.len(), 2, "{remaining_ids:?}");
    assert!(remaining_ids.contains(&node_b_id.as_str()));
    assert!(remaining_ids.contains(&vm_b_id.as_str()));
    let storage = get(&hub, "/api/v2/storage").await;
    assert_eq!(storage.as_array().map(Vec::len), Some(1), "{storage}");
    assert_eq!(storage[0]["asset_id"], node_b_id);
    let edges = get(&hub, "/api/v2/edges").await;
    assert_eq!(edges.as_array().map(Vec::len), Some(1), "{edges}");

    // Removing Rack B leaves zero leftovers.
    let (status, _) = call(
        &hub,
        HUB_TOKEN,
        Method::DELETE,
        &format!("{CONNECTIONS}/{id_b}"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    for list in [
        CONNECTIONS,
        "/api/v2/nodes",
        "/api/v2/storage",
        "/api/v2/edges",
    ] {
        assert_eq!(get(&hub, list).await, json!([]), "{list}");
    }
}
