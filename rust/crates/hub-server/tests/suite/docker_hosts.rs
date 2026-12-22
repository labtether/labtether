//! An admin adds a Docker host; its containers are listed and controlled.

use http::{Method, StatusCode};
use labtether_hub_server::TestHub;
use labtether_hub_server::data_key::DataKey;
use serde_json::{Value, json};

use crate::fake_docker::{FakeDocker, PLEX, STUCK};
use crate::http_calls::call;
use crate::pki::shared_test_pki;

const HUB_TOKEN: &str = "hub-api-token";
const HOSTS: &str = "/api/v2/connectors/docker";
const TEST: &str = "/api/v2/connectors/docker/test";

async fn post(hub: &TestHub, path: &str, body: Value) -> (StatusCode, Value) {
    call(hub, HUB_TOKEN, Method::POST, path, Some(body)).await
}

async fn get(hub: &TestHub, path: &str) -> Value {
    let (status, answer) = call(hub, HUB_TOKEN, Method::GET, path, None).await;
    assert_eq!(status, StatusCode::OK, "{path}: {answer}");
    answer
}

async fn act(hub: &TestHub, container: &str, action: &str) -> (StatusCode, Value) {
    let path = format!("{HOSTS}/docker-01/containers/{container}/{action}");
    let (status, answer) = call(hub, HUB_TOKEN, Method::POST, &path, None).await;
    (status, answer["error"].clone())
}

async fn state_of(hub: &TestHub, container: &str) -> Value {
    let all = get(hub, "/api/v2/containers").await;
    let mut all = all.as_array().expect("containers").iter();
    let found = all.find(|item| item["id"] == container);
    found.expect("container")["state"].clone()
}

/// Risk: a host cannot be added, or a failed stop or a host that is down looks like success.
#[tokio::test]
async fn containers_of_an_added_host_are_listed_and_controlled() {
    let docker = FakeDocker::start(false).await;
    let hub = TestHub::start(HUB_TOKEN, "agent-token").await;
    let new = json!({"name": "Docker 01", "address": docker.address()});
    let (status, tested) = post(&hub, TEST, new.clone()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        tested,
        json!({"ok": true, "docker_version": "29.0.0", "container_count": 2, "error": null})
    );
    assert_eq!(get(&hub, HOSTS).await, json!([]), "a test saves nothing");

    let (status, added) = post(&hub, HOSTS, new.clone()).await;
    assert_eq!(status, StatusCode::CREATED, "{added}");
    assert_eq!(added["id"], "docker-01");
    assert_eq!(added["reachable"], true);
    let (status, _) = post(&hub, HOSTS, new).await;
    assert_eq!(status, StatusCode::CONFLICT);
    let nodes = get(&hub, "/api/v2/nodes").await;
    assert_eq!(nodes[0]["name"], "Docker 01");
    assert_eq!(nodes[0]["type"], "container-host");

    assert_eq!(act(&hub, PLEX, "stop").await.0, StatusCode::OK);
    assert_eq!(state_of(&hub, PLEX).await, "exited");
    assert_eq!(act(&hub, PLEX, "restart").await.0, StatusCode::OK);
    assert_eq!(state_of(&hub, PLEX).await, "running");
    let (status, error) = act(&hub, STUCK, "stop").await;
    assert_eq!(status, StatusCode::BAD_GATEWAY);
    let reason = "Docker 01 could not stop stuck: cannot stop container: permission denied.";
    assert_eq!(error, reason);
    assert_eq!(state_of(&hub, STUCK).await, "running");

    docker.go_down().await;
    let (status, error) = act(&hub, PLEX, "stop").await;
    assert_eq!(status, StatusCode::BAD_GATEWAY);
    assert_eq!(error, "No answer from Docker 01.");
    let (_, tested) = post(&hub, &format!("{HOSTS}/docker-01/test"), Value::Null).await;
    assert_eq!(tested["ok"], false);
    let hosts = get(&hub, HOSTS).await;
    assert_eq!(hosts[0]["reachable"], false);
    assert_eq!(hosts[0]["error"], "No answer from Docker 01.");

    let path = format!("{HOSTS}/docker-01");
    let (status, _) = call(&hub, HUB_TOKEN, Method::DELETE, &path, None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    for list in [HOSTS, "/api/v2/containers/hosts", "/api/v2/nodes"] {
        assert_eq!(get(&hub, list).await, json!([]), "{list}");
    }
    let audit = get(&hub, "/api/v2/audit").await.to_string();
    for action in ["docker.host.added", "docker.host.removed"] {
        assert!(audit.contains(action), "{action}");
    }
}

/// Risk: somebody who is not an admin makes the Hub connect to an address, the Hub opens a
/// local socket, or a host that was never reached is saved.
#[tokio::test]
async fn only_an_admin_adds_a_host_and_only_one_that_answers() {
    let docker = FakeDocker::start(false).await;
    let hub = TestHub::start(HUB_TOKEN, "agent-token").await;
    let new = json!({"name": "docker01", "address": docker.address()});
    let key = json!({"name": "script", "role": "operator",
        "scopes": ["docker:read", "docker:write", "connectors:write"]});
    let (_, key) = post(&hub, "/api/v2/api-keys", key).await;
    let key = key["secret"].as_str().expect("secret");
    let own = format!("{HOSTS}/docker01");
    for (method, path) in [
        (Method::POST, HOSTS),
        (Method::POST, TEST),
        (Method::DELETE, own.as_str()),
    ] {
        let (status, _) = call(&hub, key, method, path, Some(new.clone())).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{path}");
    }

    let web = hub.base_url();
    for (address, expected) in [
        ("unix:///var/run/docker.sock", StatusCode::BAD_REQUEST),
        ("tcp://docker01:2375/v1.52/images", StatusCode::BAD_REQUEST),
        ("tcp://127.0.0.1:9", StatusCode::BAD_GATEWAY),
        // This Hub answers there, but it is not Docker.
        (web.as_str(), StatusCode::BAD_GATEWAY),
    ] {
        let body = json!({"name": "docker01", "address": address});
        let (status, answer) = post(&hub, HOSTS, body).await;
        assert_eq!(status, expected, "{address}: {answer}");
    }
    assert_eq!(get(&hub, HOSTS).await, json!([]));
}

/// Risk: the client key is not used, is sent back, or is kept without encryption.
#[tokio::test]
async fn client_certificate_is_used_and_its_key_stays_in_the_hub() {
    let docker = FakeDocker::start(true).await;
    let hub = TestHub::start(HUB_TOKEN, "agent-token").await;
    let pki = shared_test_pki();
    let ca = std::str::from_utf8(pki.ca_pem()).expect("PEM");
    let (cert, key) = pki.client_pems();
    let mut new = json!({"name": "docker01", "address": docker.address(), "ca_cert_pem": ca});
    let (_, tested) = post(&hub, TEST, new.clone()).await;
    // Docker closes the connection; whether its reason still arrives is up to the network.
    let reasons = [
        "No secure connection to docker01. Check the address and the certificates.",
        "No answer from docker01.",
    ];
    assert!(reasons.iter().any(|reason| tested["error"] == *reason));
    new["client_cert_pem"] = json!(cert);
    let (status, _) = post(&hub, HOSTS, new.clone()).await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "a certificate needs its key"
    );
    new["client_key_pem"] = json!(key);
    let (status, answer) = post(&hub, HOSTS, new.clone()).await;
    assert_eq!(status, StatusCode::CONFLICT, "no data key: {answer}");

    let data_key = data_encoding::BASE64.encode(&[7; 32]);
    hub.state.key().set(DataKey::parse(&data_key));
    let (status, added) = post(&hub, HOSTS, new).await;
    assert_eq!(status, StatusCode::CREATED, "{added}");
    assert_eq!(added["tls"], true);
    assert_eq!(added["has_client_certificate"], true);
    assert_eq!(state_of(&hub, PLEX).await, "running");
    for path in [HOSTS, "/api/v2/connectors", "/api/v2/audit"] {
        let answer = get(&hub, path).await.to_string();
        assert!(!answer.contains("PRIVATE KEY"), "{path}");
    }
    assert!(!added.to_string().contains("PRIVATE KEY"));
}
