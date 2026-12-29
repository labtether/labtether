//! Private Docker registries and Compose `.env` files: admin RBAC, AES-256-GCM persistence,
//! `X-Registry-Auth` pull headers, and forwarding `.env` + registry credentials to stack agents.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use data_encoding::BASE64;
use futures_util::SinkExt;
use http::{Method, StatusCode};
use labtether_hub_db::SqliteStore;
use labtether_hub_server::data_key::DataKey;
use labtether_hub_server::{AppState, PgHubRepos, TestHub};
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::Message;

use crate::device_enrollment::{Agent, come_back};
use crate::fake_engine::Engine;
use crate::http_calls::call;

const HUB_TOKEN: &str = "hub-api-token";
const SHARED: &str = "shared-agent-token";
const REGISTRIES: &str = "/api/v2/connectors/docker-registries";
const HOSTS: &str = "/api/v2/connectors/docker";
const WEB_STACK: &str = "/api/v2/stacks/nas01/web";

struct TempDir(PathBuf);
impl TempDir {
    fn new(tag: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "labtether-registry-test-{tag}-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&path).expect("create temp dir");
        Self(path)
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

async fn beat(hub: &TestHub, agent: &mut Agent) {
    let data = json!({"asset_id": "nas01", "type": "server", "name": "nas01", "source": "agent",
        "status": "online", "platform": "linux", "capabilities": ["stacks"]});
    let frame = json!({"kind": "heartbeat", "data": data}).to_string();
    agent.socket.send(Message::text(frame)).await.expect("send");
    for _ in 0..200 {
        let (_, nodes) = call(hub, HUB_TOKEN, Method::GET, "/api/v2/nodes", None).await;
        let is_known = nodes.as_array().is_some_and(|nodes| !nodes.is_empty());
        if is_known && !hub.state.ws().agents().stack_devices().is_empty() {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    panic!("the heartbeat did not arrive");
}

async fn asked_stack(
    hub: &TestHub,
    agent: &mut Agent,
    (method, path, body): (Method, &str, Option<Value>),
    reply: Value,
) -> (StatusCode, Value, Value) {
    let call = call(hub, HUB_TOKEN, method, path, body);
    let answer = async {
        let frame = agent.next().await.expect("a stack question");
        assert_eq!(frame["kind"], "stack_request", "{frame}");
        let reply = json!({
            "kind": "stack_reply",
            "request_id": frame["request_id"],
            "reply": reply,
        });
        agent
            .socket
            .send(Message::text(reply.to_string()))
            .await
            .expect("reply");
        frame["request"].clone()
    };
    let ((status, said), request) = tokio::join!(call, answer);
    (status, said, request)
}

/// Risk: a non-admin modifies saved registries, registry passwords leak into API/audit responses,
/// or container pulls fail to send `X-Registry-Auth` for the matching registry.
#[tokio::test]
async fn registry_crud_enforces_admin_redacts_secrets_and_authenticates_pulls() {
    let engine = Engine::default();
    let docker = engine.start().await;
    let hub = TestHub::start(HUB_TOKEN, SHARED).await;
    let host = json!({"name": "docker01", "address": docker.address()});
    let (status, _) = call(&hub, HUB_TOKEN, Method::POST, HOSTS, Some(host)).await;
    assert_eq!(status, StatusCode::CREATED);

    let new_reg = json!({
        "name": "GitHub Registry",
        "server": "https://GHCR.IO/",
        "username": "bot-user",
        "password": "ghcr-super-secret-password"
    });

    // Operators with docker:write / connectors:write can list metadata but cannot mutate.
    let key_req = json!({
        "name": "script",
        "role": "operator",
        "scopes": ["docker:read", "docker:write", "connectors:write"]
    });
    let (_, key_body) = call(
        &hub,
        HUB_TOKEN,
        Method::POST,
        "/api/v2/api-keys",
        Some(key_req),
    )
    .await;
    let op_key = key_body["secret"].as_str().expect("secret");
    let (status, _) = call(&hub, op_key, Method::GET, REGISTRIES, None).await;
    assert_eq!(status, StatusCode::OK);
    for (method, path) in [
        (Method::POST, REGISTRIES.to_owned()),
        (Method::PUT, format!("{REGISTRIES}/github-registry")),
        (Method::DELETE, format!("{REGISTRIES}/github-registry")),
    ] {
        let (status, _) = call(&hub, op_key, method, &path, Some(new_reg.clone())).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{path}");
    }

    // Without a Hub DataKey, saving a secret is refused.
    let (status, _) = call(
        &hub,
        HUB_TOKEN,
        Method::POST,
        REGISTRIES,
        Some(new_reg.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);

    hub.state
        .key()
        .set(DataKey::parse(&BASE64.encode(&[9; 32])));
    let (status, added) = call(
        &hub,
        HUB_TOKEN,
        Method::POST,
        REGISTRIES,
        Some(new_reg.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{added}");
    assert_eq!(added["id"], "github-registry");
    assert_eq!(added["server"], "ghcr.io");
    assert_eq!(added["username"], "bot-user");
    assert!(!added.to_string().contains("ghcr-super-secret-password"));

    // Duplicate server is refused.
    let dup = json!({
        "name": "Other GHCR",
        "server": "ghcr.io",
        "username": "u",
        "password": "p"
    });
    let (status, _) = call(&hub, HUB_TOKEN, Method::POST, REGISTRIES, Some(dup)).await;
    assert_eq!(status, StatusCode::CONFLICT);

    // Update name/username while omitting password preserves the saved secret.
    let update_url = format!("{REGISTRIES}/github-registry");
    let update = json!({
        "name": "GHCR Prod",
        "server": "ghcr.io",
        "username": "bot-prod"
    });
    let (status, updated) = call(&hub, HUB_TOKEN, Method::PUT, &update_url, Some(update)).await;
    assert_eq!(status, StatusCode::OK, "{updated}");
    assert_eq!(updated["name"], "GHCR Prod");
    assert_eq!(updated["username"], "bot-prod");

    // Creating a container from ghcr.io sends matching X-Registry-Auth; public nginx sends none.
    let containers_url = format!("{HOSTS}/docker01/containers");
    let (status, _) = call(
        &hub,
        HUB_TOKEN,
        Method::POST,
        &containers_url,
        Some(json!({"name": "priv", "image": "ghcr.io/example/app:1.0"})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let (status, _) = call(
        &hub,
        HUB_TOKEN,
        Method::POST,
        &containers_url,
        Some(json!({"name": "pub", "image": "nginx:1.29"})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);

    let pulls = engine.pull_auth_headers();
    assert_eq!(pulls.len(), 2, "{pulls:?}");
    let (priv_img, priv_hdr) = &pulls[0];
    assert_eq!(priv_img, "ghcr.io/example/app:1.0");
    let decoded = BASE64
        .decode(
            priv_hdr
                .as_deref()
                .expect("X-Registry-Auth header")
                .as_bytes(),
        )
        .expect("base64");
    let auth_json: Value = serde_json::from_slice(&decoded).expect("json");
    assert_eq!(
        auth_json,
        json!({
            "username": "bot-prod",
            "password": "ghcr-super-secret-password",
            "serveraddress": "ghcr.io"
        })
    );
    assert_eq!(pulls[1], ("nginx:1.29".to_owned(), None));

    // Delete removes it and logs audit without secrets.
    let (status, _) = call(&hub, HUB_TOKEN, Method::DELETE, &update_url, None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (_, list) = call(&hub, HUB_TOKEN, Method::GET, REGISTRIES, None).await;
    assert_eq!(list, json!([]));

    let (_, audit) = call(&hub, HUB_TOKEN, Method::GET, "/api/v2/audit", None).await;
    let audit_text = audit.to_string();
    assert!(!audit_text.contains("ghcr-super-secret-password"));
    for event in [
        "docker.registry.added",
        "docker.registry.updated",
        "docker.registry.removed",
    ] {
        assert!(
            audit_text.contains(event),
            "missing {event} in {audit_text}"
        );
    }
}

/// Risk: `.env` text or saved registry credentials are dropped between Hub and agent, or leaked
/// into the audit log.
#[tokio::test]
async fn stacks_forward_env_and_registries_without_logging_secrets() {
    let hub = TestHub::start(HUB_TOKEN, SHARED).await;
    hub.state
        .key()
        .set(DataKey::parse(&BASE64.encode(&[11; 32])));
    let (status, _) = call(
        &hub,
        HUB_TOKEN,
        Method::POST,
        REGISTRIES,
        Some(json!({
            "name": "GHCR",
            "server": "ghcr.io",
            "username": "deploy",
            "password": "reg-stack-secret"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);

    let mut agent = come_back(&hub, SHARED, "nas01").await;
    beat(&hub, &mut agent).await;

    let ran = json!({"answer": "ran", "ok": true, "output": "ok"});
    let deploy_body = json!({
        "text": "services:\n  app:\n    image: ghcr.io/example/app:1\n",
        "env": "DB_PASS=env-top-secret\n"
    });
    let (status, _, request) = asked_stack(
        &hub,
        &mut agent,
        (Method::PUT, WEB_STACK, Some(deploy_body.clone())),
        ran.clone(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(request["env"], "DB_PASS=env-top-secret\n");
    assert_eq!(
        request["registries"],
        json!([{"server": "ghcr.io", "username": "deploy", "password": "reg-stack-secret"}])
    );

    let (status, _, request) = asked_stack(
        &hub,
        &mut agent,
        (
            Method::POST,
            &format!("{WEB_STACK}/check"),
            Some(deploy_body),
        ),
        ran.clone(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(request["env"], "DB_PASS=env-top-secret\n");

    let (status, file_resp, _) = asked_stack(
        &hub,
        &mut agent,
        (Method::GET, &format!("{WEB_STACK}/file"), None),
        json!({
            "answer": "text",
            "text": "services: {}",
            "env": "DB_PASS=env-top-secret\n",
            "version": "v2"
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(file_resp["env"], "DB_PASS=env-top-secret\n");

    let (status, _, request) = asked_stack(
        &hub,
        &mut agent,
        (Method::POST, &format!("{WEB_STACK}/update"), None),
        ran,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(request["registries"][0]["server"], "ghcr.io");

    let (status, list_resp, _) = asked_stack(
        &hub,
        &mut agent,
        (Method::GET, "/api/v2/stacks", None),
        json!({
            "answer": "stacks",
            "stacks": [{"name": "web", "managed": true, "has_env": true, "containers": []}]
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(list_resp["stacks"][0]["has_env"], true);

    let (_, audit) = call(&hub, HUB_TOKEN, Method::GET, "/api/v2/audit", None).await;
    let audit_text = audit.to_string();
    assert!(!audit_text.contains("env-top-secret"));
    assert!(!audit_text.contains("reg-stack-secret"));
}

/// Risk: saved registries are lost on Hub restart, stored in plaintext in SQLite, or fail to
/// surface a clear message if the Hub encryption key changes.
#[tokio::test]
async fn registries_persist_encrypted_in_sqlite_across_restarts() {
    let dir = TempDir::new("sqlite-reg");
    let url = format!("sqlite://{}", dir.0.join("hub.db").display());
    let start = |store: Arc<SqliteStore>, key_byte: u8| async move {
        let state = AppState::with_sqlite(store, HUB_TOKEN, SHARED, false, false);
        state
            .key()
            .set(DataKey::parse(&BASE64.encode(&[key_byte; 32])));
        state.hydrate_from_postgres().await.expect("hydrate");
        TestHub::start_with_state(state).await
    };

    let store = Arc::new(
        SqliteStore::connect_and_migrate(&url)
            .await
            .expect("sqlite"),
    );
    let hub = start(Arc::clone(&store), 7).await;
    let (status, _) = call(
        &hub,
        HUB_TOKEN,
        Method::POST,
        REGISTRIES,
        Some(json!({
            "name": "Private Lab",
            "server": "registry.example.test:5000",
            "username": "lab",
            "password": "sqlite-sealed-password"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    drop(hub);

    // Ciphertext in SQLite must not contain the plaintext password.
    let repos = PgHubRepos::from_sqlite(&store);
    let sealed = repos
        .secrets
        .get_secret("docker-registry", "private-lab")
        .await
        .expect("query")
        .expect("secret row");
    assert!(
        !sealed
            .ciphertext
            .windows("sqlite-sealed-password".len())
            .any(|w| w == b"sqlite-sealed-password")
    );

    // Restart with the same key: registry hydrates cleanly with no problem.
    let hub = start(Arc::clone(&store), 7).await;
    let (status, list) = call(&hub, HUB_TOKEN, Method::GET, REGISTRIES, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(list[0]["server"], "registry.example.test:5000");
    assert_eq!(list[0]["problem"], Value::Null);
    drop(hub);

    // Restart with a different key: metadata stays visible with a clear problem sentence.
    let hub = start(Arc::clone(&store), 8).await;
    let (status, list) = call(&hub, HUB_TOKEN, Method::GET, REGISTRIES, None).await;
    assert_eq!(status, StatusCode::OK);
    let problem = list[0]["problem"].as_str().expect("problem sentence");
    assert!(problem.contains("cannot be read"), "{problem}");
    drop(hub);
}
