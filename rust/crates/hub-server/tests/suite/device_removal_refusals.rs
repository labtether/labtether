//! Who may remove a device, and which devices cannot be removed.

use http::{Method, StatusCode};
use labtether_hub_server::TestHub;
use serde_json::{Value, json};

use crate::device_enrollment::come_back;
use crate::fake_docker::FakeDocker;
use crate::group_targets::{HUB_TOKEN, SHARED, heartbeat, post};
use crate::http_calls::call;

async fn remove(hub: &TestHub, token: &str, id: &str) -> (StatusCode, Value) {
    let path = format!("/api/v2/assets/{id}");
    call(hub, token, Method::DELETE, &path, None).await
}

/// Risk: an operator or a limited key removes a device, a device that is at work loses its
/// monitoring by one wrong click, or one that comes from a Docker host is back a minute later.
#[tokio::test]
async fn only_an_admin_removes_a_device_and_only_one_that_is_gone() {
    let hub = TestHub::start(HUB_TOKEN, SHARED).await;
    assert_eq!(heartbeat(&hub, "nas01", "nas01").await.0, StatusCode::OK);
    for (role, scopes) in [
        ("operator", json!(["assets:write"])),
        ("admin", json!(["assets:write", "credentials:write"])),
    ] {
        let key = json!({"name": role, "role": role, "scopes": scopes});
        let (status, key) = post(&hub, "/api/v2/api-keys", key).await;
        assert_eq!(status, StatusCode::CREATED, "{key}");
        let secret = key["secret"].as_str().expect("secret");
        let (status, answer) = remove(&hub, secret, "nas01").await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{role}: {answer}");
    }

    let agent = come_back(&hub, SHARED, "nas01").await;
    let (status, answer) = remove(&hub, HUB_TOKEN, "nas01").await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(
        answer["error"],
        "nas01 is connected now. Uninstall or stop its agent first, then remove it."
    );

    let docker = FakeDocker::start(false).await;
    let host = json!({"name": "Docker 01", "address": docker.address()});
    let (status, added) = post(&hub, "/api/v2/connectors/docker", host).await;
    assert_eq!(status, StatusCode::CREATED, "{added}");
    let (status, answer) = remove(&hub, HUB_TOKEN, "docker:docker-01").await;
    assert_eq!(status, StatusCode::CONFLICT);
    let words = answer["error"].as_str().expect("words");
    assert!(words.contains("the Docker host Docker 01"), "{words}");

    drop(agent);
    for _ in 0..50 {
        if remove(&hub, HUB_TOKEN, "nas01").await.0 == StatusCode::NO_CONTENT {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    panic!("a device whose agent has left can be removed");
}
