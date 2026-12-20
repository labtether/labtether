//! Loopback HTTP integration tests for [`DockerClient`] and [`PortainerClient`].

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::IntoResponse;
use axum::routing::{get, post};
use axum::{Json, Router};
use labtether_connector_docker::{
    ConnectorError, ContainerAction, DockerClient, MAX_RESPONSE_BYTES, PortainerClient,
};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::sync::Mutex;

const VALID_ID: &str = "0123456789abcdef0123456789abcdef";
const STOPPED_ID: &str = "fedcba9876543210fedcba9876543210";
const API_KEY: &str = "ptr_example_test_key_do_not_leak";

#[derive(Clone, Default)]
struct DockerState {
    actions: Arc<Mutex<Vec<String>>>,
    running: Arc<Mutex<bool>>,
    requests: Arc<Mutex<usize>>,
}

#[derive(Clone)]
struct PortainerState {
    stack_status: Arc<Mutex<i64>>,
    last_query: Arc<Mutex<Option<String>>>,
}

async fn spawn_router(app: Router) -> (String, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind loopback listener");
    let addr = listener.local_addr().expect("listener local addr");
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{addr}"), handle)
}

async fn docker_list_containers(State(state): State<DockerState>, uri: Uri) -> Json<Value> {
    *state.requests.lock().await += 1;
    let all = uri.query() == Some("all=true");
    let running = *state.running.lock().await;
    let mut items = vec![json!({
        "Id": VALID_ID,
        "Names": ["/docker01-web"],
        "Image": "nginx:1.27",
        "ImageID": "sha256:aaa111",
        "State": if running { "running" } else { "exited" },
        "Status": if running { "Up 10 minutes" } else { "Exited (0)" },
        "Created": 1_730_000_000,
        "Ports": [{"IP": "192.0.2.30", "PrivatePort": 80, "PublicPort": 8080, "Type": "tcp"}],
        "Labels": null
    })];
    if all {
        items.push(json!({
            "Id": STOPPED_ID,
            "Names": null,
            "Image": "busybox:latest",
            "ImageID": "sha256:bbb222",
            "State": "exited",
            "Status": "Exited (0)",
            "Created": 1_729_000_000,
            "Ports": null,
            "Labels": {"com.docker.compose.project": "demo"}
        }));
    }
    Json(Value::Array(items))
}

async fn docker_inspect_container(
    State(state): State<DockerState>,
    Path(id): Path<String>,
) -> impl IntoResponse {
    *state.requests.lock().await += 1;
    if id != VALID_ID {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({"message": "container not found"})),
        );
    }
    let running = *state.running.lock().await;
    (
        StatusCode::OK,
        Json(json!({
            "Id": VALID_ID,
            "Name": "/docker01-web",
            "Created": "2026-10-01T00:00:00Z",
            "Image": "sha256:aaa111",
            "RestartCount": 1,
            "State": {
                "Status": if running { "running" } else { "exited" },
                "Running": running,
                "Paused": false,
                "Restarting": false,
                "OOMKilled": false,
                "ExitCode": 0,
                "Error": "",
                "StartedAt": "2026-10-01T00:00:01Z",
                "FinishedAt": ""
            },
            "Config": {
                "Hostname": "docker01",
                "Image": "nginx:1.27",
                "Env": ["SECRET_TOKEN=never-expose"],
                "Labels": {"role": "web"}
            }
        })),
    )
}

async fn docker_container_action(
    State(state): State<DockerState>,
    Path((id, action)): Path<(String, String)>,
) -> impl IntoResponse {
    *state.requests.lock().await += 1;
    if id != VALID_ID {
        return StatusCode::NOT_FOUND;
    }
    state.actions.lock().await.push(format!("{id}:{action}"));
    match action.as_str() {
        "start" | "restart" => *state.running.lock().await = true,
        "stop" => *state.running.lock().await = false,
        _ => return StatusCode::BAD_REQUEST,
    }
    StatusCode::NO_CONTENT
}

async fn docker_list_images(State(state): State<DockerState>) -> Json<Value> {
    *state.requests.lock().await += 1;
    Json(json!([
        {
            "Id": "sha256:aaa111",
            "RepoTags": ["nginx:1.27"],
            "RepoDigests": ["nginx@sha256:1234"],
            "Size": 192_000_000,
            "Created": 1_730_000_000,
            "Labels": null
        },
        {
            "Id": "sha256:ccc333",
            "RepoTags": null,
            "RepoDigests": null,
            "Size": 10_000_000,
            "Created": 1_729_000_000,
            "Labels": null
        }
    ]))
}

async fn docker_oversized() -> Vec<u8> {
    vec![b'a'; MAX_RESPONSE_BYTES + 1]
}

fn check_api_key(headers: &HeaderMap) -> bool {
    headers
        .get("x-api-key")
        .and_then(|value| value.to_str().ok())
        == Some(API_KEY)
}

async fn portainer_endpoints(headers: HeaderMap) -> impl IntoResponse {
    if !check_api_key(&headers) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"message": "Invalid API key"})),
        );
    }
    (
        StatusCode::OK,
        Json(json!([{
            "Id": 1,
            "Name": "docker01",
            "Type": 1,
            "URL": "tcp://192.0.2.30:2375",
            "Status": 1
        }])),
    )
}

async fn portainer_stacks(
    State(state): State<PortainerState>,
    headers: HeaderMap,
) -> impl IntoResponse {
    if !check_api_key(&headers) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"message": "Invalid API key"})),
        );
    }
    let status = *state.stack_status.lock().await;
    (
        StatusCode::OK,
        Json(json!([{
            "Id": 5,
            "Name": "media",
            "Type": 2,
            "EndpointId": 1,
            "Status": status,
            "EntryPoint": "docker-compose.yml",
            "CreatedBy": "admin",
            "GitConfig": {"URL": "https://example.invalid/stacks/media.git"}
        }])),
    )
}

async fn portainer_inspect_stack(
    State(state): State<PortainerState>,
    headers: HeaderMap,
    Path(id): Path<i64>,
) -> impl IntoResponse {
    if !check_api_key(&headers) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"message": "Invalid API key"})),
        );
    }
    if id != 5 {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({"message": "Unable to find a stack with the specified identifier"})),
        );
    }
    let status = *state.stack_status.lock().await;
    (
        StatusCode::OK,
        Json(json!({
            "Id": 5,
            "Name": "media",
            "Type": 2,
            "EndpointId": 1,
            "Status": status,
            "EntryPoint": "docker-compose.yml",
            "CreatedBy": "admin",
            "Env": [{"name": "DB_PASSWORD", "value": "secret-do-not-expose"}]
        })),
    )
}

async fn portainer_stack_action(
    State(state): State<PortainerState>,
    headers: HeaderMap,
    Path((id, action)): Path<(i64, String)>,
    uri: Uri,
) -> impl IntoResponse {
    if !check_api_key(&headers) {
        return StatusCode::UNAUTHORIZED;
    }
    if id != 5 {
        return StatusCode::NOT_FOUND;
    }
    *state.last_query.lock().await = uri.query().map(str::to_owned);
    match action.as_str() {
        "start" => *state.stack_status.lock().await = 1,
        "stop" => *state.stack_status.lock().await = 2,
        _ => return StatusCode::BAD_REQUEST,
    }
    StatusCode::OK
}

/// Risk: Docker path traversal, malformed IDs, null JSON arrays/maps, or oversized
/// responses could trigger unintended daemon routes, decode failures, or unbounded memory use.
#[tokio::test]
async fn docker_client_lists_inspects_acts_and_rejects_invalid_ids_and_oversized_body() {
    let state = DockerState {
        running: Arc::new(Mutex::new(true)),
        ..DockerState::default()
    };
    let app = Router::new()
        .route("/containers/json", get(docker_list_containers))
        .route("/containers/{id}/json", get(docker_inspect_container))
        .route("/containers/{id}/{action}", post(docker_container_action))
        .route("/images/json", get(docker_list_images))
        .route("/oversized/images/json", get(docker_oversized))
        .with_state(state.clone());
    let (base_url, handle) = spawn_router(app).await;

    let client = DockerClient::new(&base_url).expect("create docker client");
    let all = client.list_containers(true).await.expect("list all");
    assert_eq!(all.len(), 2);
    assert_eq!(all[0].id, VALID_ID);
    assert!(all[0].labels.is_empty());
    assert!(all[1].names.is_empty());

    let running = client.list_containers(false).await.expect("list running");
    assert_eq!(running.len(), 1);

    let inspected = client
        .inspect_container(VALID_ID)
        .await
        .expect("inspect container");
    assert_eq!(inspected.name, "/docker01-web");
    assert!(!format!("{inspected:?}").contains("never-expose"));

    client
        .container_action(VALID_ID, ContainerAction::Stop)
        .await
        .expect("stop container");
    assert!(
        !client
            .inspect_container(VALID_ID)
            .await
            .expect("inspect after stop")
            .state
            .expect("state present")
            .running
    );

    client
        .container_action(VALID_ID, ContainerAction::Start)
        .await
        .expect("start container");
    client
        .container_action(VALID_ID, ContainerAction::Restart)
        .await
        .expect("restart container");
    let recorded = state.actions.lock().await.clone();
    assert_eq!(
        recorded,
        vec![
            format!("{VALID_ID}:stop"),
            format!("{VALID_ID}:start"),
            format!("{VALID_ID}:restart"),
        ]
    );

    let images = client.list_images().await.expect("list images");
    assert_eq!(images.len(), 2);
    assert!(images[1].repo_tags.is_empty());

    let requests_before = *state.requests.lock().await;
    for bad_id in [
        "",
        "short",
        "../containers/json",
        "0123456789ab/kill",
        "0123456789ab?force=1",
        "zzzzzzzzzzzz",
    ] {
        assert!(matches!(
            client.inspect_container(bad_id).await,
            Err(ConnectorError::InvalidContainerId(_))
        ));
        assert!(matches!(
            client.container_action(bad_id, ContainerAction::Stop).await,
            Err(ConnectorError::InvalidContainerId(_))
        ));
    }
    assert_eq!(*state.requests.lock().await, requests_before);

    let oversized_client =
        DockerClient::new(&format!("{base_url}/oversized")).expect("oversized client");
    assert!(matches!(
        oversized_client.list_images().await,
        Err(ConnectorError::ResponseTooLarge)
    ));

    handle.abort();
}

/// Risk: missing or wrong `X-API-Key` handling, unredacted Debug formatting, leaked
/// stack env values, or invalid URL/CA/ID inputs could break auth or expose secrets.
#[tokio::test]
async fn portainer_client_enforces_api_key_redacts_debug_and_manages_stacks() {
    let state = PortainerState {
        stack_status: Arc::new(Mutex::new(2)),
        last_query: Arc::new(Mutex::new(None)),
    };
    let app = Router::new()
        .route("/api/endpoints", get(portainer_endpoints))
        .route("/api/stacks", get(portainer_stacks))
        .route("/api/stacks/{id}", get(portainer_inspect_stack))
        .route("/api/stacks/{id}/{action}", post(portainer_stack_action))
        .with_state(state.clone());
    let (base_url, handle) = spawn_router(app).await;

    let client = PortainerClient::new(&base_url, API_KEY).expect("create portainer client");
    let debug_text = format!("{client:?}");
    assert!(debug_text.contains("<redacted>"));
    assert!(!debug_text.contains(API_KEY));

    let bad_client =
        PortainerClient::new(&base_url, "wrong-api-key").expect("create bad portainer client");
    assert!(matches!(
        bad_client.list_endpoints().await,
        Err(ConnectorError::Unauthorized)
    ));
    assert!(matches!(
        bad_client.list_stacks().await,
        Err(ConnectorError::Unauthorized)
    ));

    let endpoints = client.list_endpoints().await.expect("list endpoints");
    assert_eq!(endpoints.len(), 1);
    assert_eq!(endpoints[0].name, "docker01");
    assert_eq!(endpoints[0].url, "tcp://192.0.2.30:2375");

    let stacks = client.list_stacks().await.expect("list stacks");
    assert_eq!(stacks.len(), 1);
    assert_eq!(stacks[0].status, 2);

    client.start_stack(5, 1).await.expect("start stack");
    assert_eq!(
        state.last_query.lock().await.as_deref(),
        Some("endpointId=1")
    );
    let started = client
        .inspect_stack(5)
        .await
        .expect("inspect started stack");
    assert_eq!(started.status, 1);
    assert!(!format!("{started:?}").contains("secret-do-not-expose"));

    client.stop_stack(5, 1).await.expect("stop stack");
    assert_eq!(
        client
            .inspect_stack(5)
            .await
            .expect("inspect stopped stack")
            .status,
        2
    );

    assert!(matches!(
        client.start_stack(0, 1).await,
        Err(ConnectorError::InvalidResourceId(_))
    ));
    assert!(matches!(
        client.stop_stack(5, -1).await,
        Err(ConnectorError::InvalidResourceId(_))
    ));
    assert!(matches!(
        PortainerClient::new("file:///etc/passwd", API_KEY),
        Err(ConnectorError::InvalidUrl(_))
    ));
    assert!(matches!(
        PortainerClient::new("https://user:pass@docker01:9443", API_KEY),
        Err(ConnectorError::InvalidUrl(_))
    ));
    assert!(matches!(
        PortainerClient::with_tls(&base_url, API_KEY, Some(b"not-a-pem"), true),
        Err(ConnectorError::Tls(_))
    ));

    handle.abort();
}
