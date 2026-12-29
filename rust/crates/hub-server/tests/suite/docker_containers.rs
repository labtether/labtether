//! A person looks at a container, makes one, updates it and reads its log.

use futures_util::StreamExt;
use http::{Method, StatusCode};
use labtether_hub_server::TestHub;
use serde_json::{Value, json};
use tokio::time::timeout;

use crate::access_removal::{CLOSE_WAIT, open, read_to_close};
use crate::fake_docker::FakeDocker;
use crate::fake_engine::Engine;
use crate::http_calls::call;
use crate::incidents::person;

const HUB_TOKEN: &str = "hub-api-token";
const HOST: &str = "/api/v2/connectors/docker/docker01";

/// A Hub with one Docker host. The host answers while the last part is kept.
async fn hub_with(engine: &Engine) -> (TestHub, FakeDocker) {
    let docker = engine.start().await;
    let hub = TestHub::start(HUB_TOKEN, "agent-token").await;
    let new = json!({"name": "docker01", "address": docker.address()});
    let (status, added) = post(&hub, HUB_TOKEN, "/api/v2/connectors/docker", new).await;
    assert_eq!(status, StatusCode::CREATED, "{added}");
    (hub, docker)
}

async fn post(hub: &TestHub, token: &str, path: &str, body: Value) -> (StatusCode, Value) {
    call(hub, token, Method::POST, path, Some(body)).await
}

async fn get(hub: &TestHub, path: &str) -> Value {
    let (status, answer) = call(hub, HUB_TOKEN, Method::GET, path, None).await;
    assert_eq!(status, StatusCode::OK, "{path}: {answer}");
    answer
}

async fn key(hub: &TestHub, scopes: &[&str]) -> (String, String) {
    let body = json!({"name": "script", "role": "operator", "scopes": scopes});
    let (status, made) = post(hub, HUB_TOKEN, "/api/v2/api-keys", body).await;
    assert_eq!(status, StatusCode::CREATED, "{made}");
    let text = |field: &str| made[field].as_str().expect("text").to_owned();
    (text("id"), text("secret"))
}

/// Risk: a container that could not start or whose image does not exist looks created, keeps
/// its name, or the reason is missing; or a password of its environment is in the audit log.
#[tokio::test]
async fn a_new_container_runs_or_dockers_reason_is_told() {
    let engine = Engine::default();
    let (hub, _docker) = hub_with(&engine).await;
    let containers = format!("{HOST}/containers");
    let new = |name: &str, image: &str| {
        json!({"name": name, "image": image, "ports": ["8080:80"],
            "environment": ["DB_PASSWORD=s3cret"], "restart_policy": "always"})
    };
    let (status, made) = post(&hub, HUB_TOKEN, &containers, new("web", "nginx:1")).await;
    assert_eq!((status, &made["ok"]), (StatusCode::CREATED, &json!(true)));
    let web = &engine.containers()[0];
    assert!(web.running);
    let ports = &web.body["HostConfig"]["PortBindings"]["80/tcp"][0]["HostPort"];
    assert_eq!(ports, "8080");
    let detail = get(&hub, &format!("{containers}/{}", web.id)).await;
    assert_eq!(detail["environment"], json!(["DB_PASSWORD"]));
    assert_eq!(detail["can_update"], true);
    assert!(!detail.to_string().contains("s3cret"));
    let values = get(&hub, &format!("{containers}/{}/environment", web.id)).await;
    assert_eq!(values[0]["value"], "s3cret");

    for (name, image, expected, reason) in [
        (
            "other",
            "busy:1",
            StatusCode::BAD_GATEWAY,
            "docker01 could not start other: driver failed programming external connectivity on \
             endpoint other: Bind for 0.0.0.0:8080 failed: port is already allocated.",
        ),
        (
            "other",
            "gone:1",
            StatusCode::BAD_GATEWAY,
            "docker01 could not pull gone:1: manifest for gone:1 not found.",
        ),
        (
            "web",
            "nginx:1",
            StatusCode::CONFLICT,
            "docker01 could not create web: Conflict. The container name \"web\" is already in \
             use by another container.",
        ),
    ] {
        let (status, refused) = post(&hub, HUB_TOKEN, &containers, new(name, image)).await;
        assert_eq!(status, expected, "{refused}");
        assert_eq!(refused["error"], reason);
        assert_eq!(engine.containers().len(), 1, "nothing of it is left");
    }
    let changes = get(&hub, "/api/v2/containers/changes").await;
    let ended = changes.as_array().expect("changes").iter();
    let ended: Vec<_> = ended.map(|change| change["ok"].as_bool()).collect();
    assert_eq!(ended, [Some(false), Some(false), Some(false), Some(true)]);
    let audit = get(&hub, "/api/v2/audit").await.to_string();
    for part in [
        "container.create",
        "container.environment",
        "web on docker01",
    ] {
        assert!(audit.contains(part), "{part}");
    }
    assert!(!audit.contains("s3cret"), "{audit}");
}

/// Risk: an update whose new container stops leaves the service down, or the old container
/// away under another name.
#[tokio::test]
async fn an_update_goes_back_when_the_new_container_stops() {
    let engine = Engine::default();
    let (hub, _docker) = hub_with(&engine).await;
    let flaky = engine.add_running("flaky", "flaky:1", json!({}));
    let update = |id: &str| format!("{HOST}/containers/{id}/update");
    let (status, refused) = post(&hub, HUB_TOKEN, &update(&flaky), Value::Null).await;
    assert_eq!(status, StatusCode::BAD_GATEWAY, "{refused}");
    assert_eq!(
        refused["error"],
        "The new flaky stopped with exit code 1. flaky runs on the old image again."
    );
    let all = engine.containers();
    assert_eq!(all.len(), 1, "the new one is gone");
    let old = &all[0];
    assert_eq!((&old.id, old.name.as_str()), (&flaky, "flaky"));
    assert!(old.running);

    let app = engine.add_running("app", "app:1", json!({}));
    let (status, updated) = post(&hub, HUB_TOKEN, &update(&app), Value::Null).await;
    assert_eq!(status, StatusCode::OK, "{updated}");
    let all = engine.containers();
    let now: Vec<_> = all
        .iter()
        .filter(|item| item.name.contains("app"))
        .collect();
    assert_eq!((now.len(), now[0].name.as_str()), (1, "app"));
    assert!(now[0].id != app && now[0].running);
    assert_eq!(now[0].body["Env"], json!(["TOKEN=s3cret"]));

    // Every swap records container.update.started before the outcome so mid-swap crashes stay audited.
    let audit = get(&hub, "/api/v2/audit").await;
    let entries = audit.as_array().expect("audit entries");
    let app_actions: Vec<&str> = entries
        .iter()
        .filter(|entry| entry["target"] == "app on docker01")
        .filter_map(|entry| entry["event_type"].as_str())
        .collect();
    // `/api/v2/audit` returns newest entries first.
    assert_eq!(
        app_actions,
        vec!["container.update", "container.update.started"]
    );
}

/// Risk: the old image is gone, so its command and variables count as set by the person. The new
/// container then runs the old command on the new image, and the Hub says that it was updated.
#[tokio::test]
async fn an_update_does_not_guess_the_settings_of_a_lost_image() {
    let engine = Engine::default();
    let (hub, _docker) = hub_with(&engine).await;
    let app = engine.add_running("app", "app:1", json!({}));
    engine.build("app:1");
    let path = format!("{HOST}/containers/{app}/update");
    let (status, refused) = post(&hub, HUB_TOKEN, &path, Value::Null).await;
    assert_eq!(status, StatusCode::CONFLICT, "{refused}");
    let reason = refused["error"].as_str().unwrap_or_default();
    assert!(reason.starts_with("docker01 no longer has the image that app was made from"));
    let all = engine.containers();
    assert_eq!((all.len(), all[0].id.as_str()), (1, app.as_str()));
    assert!(all[0].running);
}

/// Risk: somebody who may only start and stop containers takes over the host with a mount, or
/// reads the passwords of a container.
#[tokio::test]
async fn changing_what_a_container_is_needs_its_own_right() {
    let engine = Engine::default();
    let (hub, _docker) = hub_with(&engine).await;
    let id = engine.add_running("web", "web:1", json!({}));
    let (_, key) = key(&hub, &["docker:read", "docker:write"]).await;
    let one = format!("{HOST}/containers/{id}");
    let stack = "/api/v2/stacks/nas01/web";
    for (method, path) in [
        (Method::POST, format!("{HOST}/containers")),
        (Method::POST, format!("{one}/update")),
        (Method::GET, format!("{one}/environment")),
        (Method::PUT, stack.to_owned()),
        (Method::GET, format!("{stack}/file")),
        (Method::POST, format!("{stack}/check")),
        (Method::POST, format!("{stack}/update")),
        (Method::DELETE, format!("{stack}?volumes=true")),
    ] {
        let body = Some(json!({"name": "x", "image": "x:1", "text": "services: {}"}));
        let (status, answer) = call(&hub, &key, method.clone(), &path, body).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{method} {path}: {answer}");
    }
    let (status, _) = call(&hub, &key, Method::GET, &one, None).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = post(&hub, &key, &format!("{one}/restart"), Value::Null).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = call(&hub, &key, Method::DELETE, &one, None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert!(engine.containers().is_empty());
}

/// Risk: a viewer reads passwords in the log, the variables or the Compose file of a container,
/// or an operator reads the values, which only an admin may.
#[tokio::test]
async fn a_viewer_sees_that_a_container_runs_and_not_what_is_in_it() {
    let engine = Engine::default();
    let (hub, _docker) = hub_with(&engine).await;
    let id = engine.add_running("web", "web:1", json!({}));
    let one = format!("{HOST}/containers/{id}");
    let stack = "/api/v2/stacks/nas01/web";
    let paths = [
        "/api/v2/containers".to_owned(),
        "/api/v2/stacks".to_owned(),
        format!("{one}/usage"),
        one.clone(),
        format!("{one}/logs?tail=100"),
        format!("{stack}/output"),
        format!("{one}/environment"),
        format!("{stack}/file"),
    ];
    // How many of these each role may ask for, from the start of the list.
    for (role, open) in [("viewer", 3), ("operator", 6), ("admin", 8)] {
        let token = person(&hub, role, role).await;
        for (at, path) in paths.iter().enumerate() {
            let (status, answer) = call(&hub, &token, Method::GET, path, None).await;
            let refused = status == StatusCode::FORBIDDEN;
            assert_eq!(refused, at >= open, "{role} {path}: {status} {answer}");
        }
    }
}

/// Risk: the log of a container does not arrive, or goes on after the access of its reader
/// was removed.
#[tokio::test]
async fn a_log_ends_with_the_access_of_its_reader() {
    let engine = Engine::default();
    let (hub, _docker) = hub_with(&engine).await;
    let id = engine.add_running("web", "web:1", json!({}));
    let (key_id, key) = key(&hub, &["docker:read"]).await;
    let path = format!("{HOST}/containers/{id}/logs?tail=100");
    let mut socket = open(&hub, &key, &path).await;
    let text = loop {
        let message = timeout(CLOSE_WAIT, socket.next()).await.expect("in time");
        let message = message.expect("open").expect("message");
        if message.is_text() {
            break message.to_string();
        }
    };
    let message: Value = serde_json::from_str(&text).expect("json");
    assert_eq!(message["kind"], "lines");
    let lines = message["lines"].as_array().expect("lines").iter();
    let lines: Vec<_> = lines.map(|line| line["l"].as_str()).collect();
    assert_eq!(lines, [Some("ready"), Some("listening")]);

    let path = format!("/api/v2/api-keys/{key_id}");
    let (status, _) = call(&hub, HUB_TOKEN, Method::DELETE, &path, None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(read_to_close(&mut socket).await.0, Some(1008));
}
