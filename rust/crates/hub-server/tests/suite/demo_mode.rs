//! Integration tests for read-only demo mode (`LABTETHER_DEMO_MODE=true`).

use std::sync::Arc;

use http::{Method, StatusCode};
use labtether_client_core::{HubClient, RawHttpHeader};
use labtether_hub_db::MemoryStore;
use labtether_hub_server::demo::{DEFAULT_DEMO_PASSWORD, DEMO_READ_ONLY_ERROR, DEMO_USERNAME};
use labtether_hub_server::{AppState, TestHub};
use serde_json::{Value, json};

use crate::http_calls::call;

async fn start_demo_hub(password: Option<&str>) -> TestHub {
    let state = AppState::with_store_and_tls(Arc::new(MemoryStore::new()), "", "", false, false);
    state
        .enable_demo_mode(password)
        .await
        .expect("enable demo mode");
    TestHub::start_with_state(state).await
}

/// Risk: Demo Hub fails to advertise `demo_mode`, breaks iOS App Review sign-in or browser
/// auto-session, or returns 403/empty responses on seeded showcase pages.
#[tokio::test]
async fn demo_mode_serves_seeded_reads_supports_login_and_browser_auto_session() {
    let hub = start_demo_hub(None).await;

    // 1. /healthz and /api/v1/discover expose demo_mode: true.
    let (st, health) = call(&hub, "", Method::GET, "/healthz", None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(health["demo_mode"], true);

    let (st, disc) = call(&hub, "", Method::GET, "/api/v1/discover", None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(disc["demo_mode"], true);

    // 2. Browser auto-session on GET /api/v2/auth/start and /api/demo/session.
    let client = HubClient::new(&hub.base_url(), None).expect("client");
    let start_resp = client
        .send_raw_request(
            "GET",
            "/api/v2/auth/start",
            &[RawHttpHeader {
                name: "x-labtether-browser".to_owned(),
                value: "1".to_owned(),
            }],
            None,
            64 * 1024,
        )
        .await
        .expect("auth/start");
    assert_eq!(start_resp.status, 200);
    let start_json: Value = serde_json::from_slice(&start_resp.body).expect("json");
    assert_eq!(start_json["username"], DEMO_USERNAME);
    assert_eq!(start_json["demo_mode"], true);
    assert!(
        start_resp.headers.iter().any(|h| {
            h.name == "set-cookie" && h.value.starts_with("__Host-labtether-session=")
        })
    );

    let head = client
        .send_raw_request("HEAD", "/api/demo/session", &[], None, 4096)
        .await
        .expect("head demo/session");
    assert_eq!(head.status, 204);

    let redir = client
        .send_raw_request(
            "GET",
            "/api/demo/session?redirect=/devices",
            &[],
            None,
            4096,
        )
        .await
        .expect("get demo/session");
    assert_eq!(redir.status, 303);
    assert!(
        redir
            .headers
            .iter()
            .any(|h| h.name == "location" && h.value == "/devices")
    );
    assert!(
        redir.headers.iter().any(|h| {
            h.name == "set-cookie" && h.value.starts_with("__Host-labtether-session=")
        })
    );

    // 3. Explicit sign-in as demo / demo-viewer (App Review flow).
    let (st, login) = call(
        &hub,
        "",
        Method::POST,
        "/api/v2/auth/login",
        Some(json!({
            "username": DEMO_USERNAME,
            "password": DEFAULT_DEMO_PASSWORD,
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{login}");
    assert_eq!(login["role"], "viewer");
    let token = login["token"].as_str().expect("token").to_owned();

    let (st, me) = call(&hub, &token, Method::GET, "/api/v2/auth/me", None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(me["username"], DEMO_USERNAME);
    assert_eq!(me["role"], "viewer");

    // 4. Every seeded showcase endpoint returns 200 with realistic sample data.
    let (st, nodes) = call(&hub, &token, Method::GET, "/api/v2/nodes", None).await;
    assert_eq!(st, StatusCode::OK);
    assert!(nodes.as_array().expect("nodes").len() >= 10);

    let (st, metrics) = call(
        &hub,
        &token,
        Method::GET,
        "/api/v2/assets/nas01/metrics?window=24h",
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{metrics}");
    assert!(
        !metrics["data"]["series"]["cpu_percent"]
            .as_array()
            .expect("cpu series")
            .is_empty()
    );

    for path in [
        "/api/v2/assets/nas01/disks",
        "/api/v2/assets/nas01/network",
        "/api/v2/assets/nas01/processes?sort=cpu",
        "/api/v2/assets/nas01/services",
        "/api/v2/assets/nas01/packages",
        "/api/v2/assets/nas01/packages/upgradable",
        "/api/v2/assets/nas01/cron",
        "/api/v2/topology",
        "/api/v2/edges",
        "/api/v2/connectors",
        "/api/v2/connectors/proxmox/demo-pve01/nodes",
        "/api/v2/connectors/proxmox/demo-pve01/nodes/pve01/guests",
        "/api/v2/connectors/docker",
        "/api/v2/containers",
        "/api/v2/containers/hosts",
        "/api/v2/stacks",
        "/api/v1/docker/hosts",
        "/api/v1/docker/stacks",
        "/api/v2/storage",
        "/api/v2/connections",
        "/api/v2/web-services",
        "/api/v1/services/web",
        "/api/v2/services",
        "/api/v2/synthetic-checks",
        "/api/v2/alerts",
        "/api/v2/alerts/rules",
        "/api/v2/alerts/silences",
        "/api/v2/incidents",
        "/api/v2/groups",
        "/api/v2/schedules",
        "/api/v2/webhooks",
        "/api/v2/actions",
        "/api/v2/updates/plans",
        "/api/v2/updates/rollouts",
        "/api/v2/logs",
        "/api/v2/audit",
        "/api/v2/audit/events",
        "/api/v2/recordings",
        "/api/v2/security/posture",
        "/api/v2/settings",
        "/api/v2/users",
    ] {
        let (st, body) = call(&hub, &token, Method::GET, path, None).await;
        assert_eq!(st, StatusCode::OK, "GET {path}: {body}");
        assert!(!body.is_null(), "GET {path} returned null");
    }

    // 5. Logout succeeds in demo mode.
    let (st, out) = call(&hub, &token, Method::POST, "/api/v2/auth/logout", None).await;
    assert_eq!(st, StatusCode::OK, "{out}");
    assert_eq!(out["revoked"], true);
}

/// Risk: mutating API calls, account deletion, push registration, or Terminal/Files/Remote View
/// session creation slip through read-only demo mode.
#[tokio::test]
async fn demo_mode_blocks_all_mutations_and_interactive_sessions_with_403() {
    let hub = start_demo_hub(Some("custom-demo-pass")).await;

    let (st, login) = call(
        &hub,
        "",
        Method::POST,
        "/api/v2/auth/login",
        Some(json!({
            "username": DEMO_USERNAME,
            "password": "custom-demo-pass",
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{login}");
    let token = login["token"].as_str().expect("token").to_owned();

    let blocked: &[(Method, &str, Option<Value>)] = &[
        (Method::POST, "/api/v2/alerts/nas01/ack", None),
        (
            Method::POST,
            "/api/v2/groups",
            Some(json!({"name": "New group"})),
        ),
        (
            Method::PATCH,
            "/api/v2/settings/retention.days",
            Some(json!({"value": 7})),
        ),
        (
            Method::DELETE,
            "/api/v2/auth/account",
            Some(json!({"password": "custom-demo-pass"})),
        ),
        (
            Method::POST,
            "/api/v2/auth/2fa/setup",
            Some(json!({"password": "custom-demo-pass"})),
        ),
        (
            Method::POST,
            "/api/v2/auth/password",
            Some(json!({"current_password": "custom-demo-pass", "new_password": "another pass"})),
        ),
        (
            Method::PUT,
            "/api/v2/users/usr_1/password",
            Some(json!({"password": "another pass"})),
        ),
        (
            Method::PUT,
            "/api/v2/users/usr_1/role",
            Some(json!({"role": "admin"})),
        ),
        (
            Method::POST,
            "/api/v1/devices/register",
            Some(json!({"device_id": "ios-1", "relay_registration_id": "a"})),
        ),
        (
            Method::PUT,
            "/live-activities/incidents/inc-demo-01/activities/act-1",
            Some(json!({"device_id": "ios-1", "relay_registration_id": "a"})),
        ),
        (
            Method::POST,
            "/api/v2/terminal/sessions",
            Some(json!({"asset_id": "pve01", "cols": 80, "rows": 24})),
        ),
        (Method::GET, "/api/v2/terminal/ses-1/ws", None),
        (
            Method::POST,
            "/api/v2/remote-view/tickets",
            Some(json!({"asset_id": "pve01", "mode": "view"})),
        ),
        (Method::GET, "/api/v2/remote-view/ws", None),
        (
            Method::POST,
            "/api/v2/assets/pve01/files/folder",
            Some(json!({"path": "/tmp/nope"})),
        ),
        (
            Method::POST,
            "/api/v2/assets/pve01/files/delete",
            Some(json!({"path": "/tmp/nope"})),
        ),
        (
            Method::POST,
            "/api/v2/agents/heartbeat",
            Some(json!({"asset_id": "rogue", "name": "rogue", "status": "online"})),
        ),
        (Method::GET, "/api/v2/backup/export", None),
    ];

    for (method, path, body) in blocked {
        let (st, resp) = call(&hub, &token, method.clone(), path, body.clone()).await;
        assert_eq!(st, StatusCode::FORBIDDEN, "{method} {path}: {resp}");
        assert_eq!(
            resp["error"], DEMO_READ_ONLY_ERROR,
            "{method} {path}: {resp}"
        );
        assert_eq!(resp["demo"], true, "{method} {path}: {resp}");
    }
}

/// Risk: demo mode flags or `/api/demo/session` leak onto normal production Hubs.
#[tokio::test]
async fn normal_mode_omits_demo_mode_and_rejects_demo_session_route() {
    let hub = TestHub::start("hub-api-token", "agent-token").await;

    let (st, health) = call(&hub, "", Method::GET, "/healthz", None).await;
    assert_eq!(st, StatusCode::OK);
    assert!(health.get("demo_mode").is_none(), "{health}");

    let (st, disc) = call(&hub, "", Method::GET, "/api/v1/discover", None).await;
    assert_eq!(st, StatusCode::OK);
    assert!(disc.get("demo_mode").is_none(), "{disc}");

    let (st, _) = call(&hub, "", Method::GET, "/api/demo/session", None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
}
