//! First admin account, API keys with scopes, and the last admin.

use http::{Method, StatusCode};
use labtether_hub_server::{OwnerSetup, TestHub};
use serde_json::{Value, json};

use crate::http_calls::call;

const HUB_TOKEN: &str = "hub-api-token";
const PASSWORD: &str = "correct horse 42";

async fn hub_with_owner() -> (TestHub, String) {
    let hub = TestHub::start(HUB_TOKEN, "agent-token").await;
    let owner = json!({"username": "demo", "password": PASSWORD});
    let (status, _) = call(
        &hub,
        HUB_TOKEN,
        Method::POST,
        "/api/v2/auth/setup",
        Some(owner),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let session = sign_in(&hub, "demo", PASSWORD).await.1;
    (
        hub,
        session["token"].as_str().unwrap_or_default().to_owned(),
    )
}

async fn sign_in(hub: &TestHub, name: &str, password: &str) -> (StatusCode, Value) {
    let body = json!({"username": name, "password": password});
    call(hub, "", Method::POST, "/api/v2/auth/login", Some(body)).await
}

async fn make_key(hub: &TestHub, token: &str, role: &str, scopes: Value) -> (StatusCode, Value) {
    let body = json!({"name": "script", "role": role, "scopes": scopes});
    call(hub, token, Method::POST, "/api/v2/api-keys", Some(body)).await
}

/// Risk: somebody who can reach a new Hub makes themselves its admin, or a second setup
/// call adds an admin or changes the password of the first one.
#[tokio::test]
async fn owner_setup_needs_the_hub_token_and_works_once() {
    let hub = TestHub::start(HUB_TOKEN, "agent-token").await;
    let owner = json!({"username": "demo", "password": PASSWORD});
    let setup = "/api/v2/auth/setup";
    for wrong in ["", "made-up", "agent-token"] {
        let (status, _) = call(&hub, wrong, Method::POST, setup, Some(owner.clone())).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "token {wrong:?}");
    }
    let weak = json!({"username": "demo", "password": "short"});
    let (status, _) = call(&hub, HUB_TOKEN, Method::POST, setup, Some(weak)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _) = call(&hub, HUB_TOKEN, Method::POST, setup, Some(owner)).await;
    assert_eq!(status, StatusCode::CREATED);

    let second = json!({"username": "other", "password": "another password 1"});
    let (status, _) = call(&hub, HUB_TOKEN, Method::POST, setup, Some(second)).await;
    assert_eq!(status, StatusCode::CONFLICT);
    let again = hub
        .state
        .ensure_owner_account("demo", "another password 1")
        .await;
    assert_eq!(again, Ok(OwnerSetup::AlreadyExists));
    assert_eq!(
        sign_in(&hub, "demo", "another password 1").await.0,
        StatusCode::UNAUTHORIZED
    );

    let (_, session) = sign_in(&hub, "demo", PASSWORD).await;
    let session = session["token"].as_str().expect("session token");
    let (status, _) = call(&hub, session, Method::GET, setup, None).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

/// Risk: an API key does more than its scopes allow, keeps working after it was deleted,
/// or its secret can be read back later.
#[tokio::test]
async fn api_key_is_limited_to_its_scopes_until_deleted() {
    let (hub, owner) = hub_with_owner().await;
    let (status, made) = make_key(&hub, &owner, "operator", json!(["assets:read"])).await;
    assert_eq!(status, StatusCode::CREATED);
    let key = made["secret"]
        .as_str()
        .expect("secret sent once")
        .to_owned();
    let id = made["id"].as_str().expect("key id").to_owned();

    let (status, _) = call(&hub, &key, Method::GET, "/api/v2/nodes", None).await;
    assert_eq!(status, StatusCode::OK);
    for path in ["/api/v2/users", "/api/v2/audit", "/api/v2/alerts"] {
        let (status, answer) = call(&hub, &key, Method::GET, path, None).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{path}: {answer}");
    }
    let power = json!({"operation": "reboot"});
    let path = "/api/v2/assets/nas01/power";
    let (status, _) = call(&hub, &key, Method::POST, path, Some(power)).await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    let (_, list) = call(&hub, &owner, Method::GET, "/api/v2/api-keys", None).await;
    assert!(
        !list.to_string().contains(&key),
        "the list must not contain the secret"
    );
    let path = format!("/api/v2/api-keys/{id}");
    assert_eq!(
        call(&hub, &owner, Method::DELETE, &path, None).await.0,
        StatusCode::NO_CONTENT
    );
    let (status, _) = call(&hub, &key, Method::GET, "/api/v2/nodes", None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

/// Risk: somebody who can reach the Hub, without a sign-in, reads where its alerts go, sends
/// them to a server of their own, or stops them. Or a route that nobody guarded, or that does
/// not exist, says more than "sign in".
#[tokio::test]
async fn notifications_need_a_sign_in() {
    let hub = TestHub::start(HUB_TOKEN, "agent-token").await;
    let area = "/api/v2/notifications";
    let channels = "/api/v2/notifications/channels";
    let body = json!({
        "name": "ntfy",
        "kind": "ntfy",
        "settings": {"server": "https://ntfy.example.com", "topic": "homelab"},
    });
    let (status, added) = call(&hub, HUB_TOKEN, Method::POST, channels, Some(body.clone())).await;
    assert_eq!(status, StatusCode::CREATED, "{added}");
    let one = format!("{channels}/{}", added["id"].as_str().expect("id"));
    for token in ["", "made-up", "agent-token"] {
        for (method, path, body) in [
            (Method::GET, area.to_owned(), None),
            (Method::POST, channels.to_owned(), Some(body.clone())),
            (Method::POST, format!("{channels}/test"), Some(body.clone())),
            (Method::PUT, one.clone(), Some(body.clone())),
            (Method::POST, format!("{one}/disable"), None),
            (Method::POST, format!("{one}/enable"), None),
            (Method::POST, format!("{one}/test"), None),
            (Method::DELETE, one.clone(), None),
        ] {
            let (status, answer) = call(&hub, token, method.clone(), &path, body).await;
            let case = format!("{method} {path} with {token:?}: {answer}");
            assert_eq!(status, StatusCode::UNAUTHORIZED, "{case}");
        }
    }
    let (status, _) = call(&hub, "", Method::GET, "/api/v2/made-up", None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (_, seen) = call(&hub, HUB_TOKEN, Method::GET, area, None).await;
    assert_eq!(seen["channels"].as_array().map(Vec::len), Some(1));
    assert_eq!(seen["channels"][0]["enabled"], true);
}

/// Risk: a limited key or a viewer makes a stronger key or account for itself.
#[tokio::test]
async fn only_a_full_admin_makes_accounts_and_keys() {
    let (hub, owner) = hub_with_owner().await;
    let (_, made) = make_key(
        &hub,
        &owner,
        "admin",
        json!(["api-keys:write", "users:write"]),
    )
    .await;
    let key = made["secret"].as_str().expect("secret").to_owned();
    assert_eq!(
        make_key(&hub, &key, "admin", json!(["*"])).await.0,
        StatusCode::FORBIDDEN
    );

    let viewer = json!({"username": "guest", "role": "viewer", "password": PASSWORD});
    let (status, _) = call(
        &hub,
        &key,
        Method::POST,
        "/api/v2/users",
        Some(viewer.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = call(&hub, &owner, Method::POST, "/api/v2/users", Some(viewer)).await;
    assert_eq!(status, StatusCode::CREATED);
    let (_, guest) = sign_in(&hub, "guest", PASSWORD).await;
    let guest = guest["token"].as_str().expect("guest session");
    assert_eq!(
        make_key(&hub, guest, "viewer", json!(["assets:read"]))
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        call(&hub, guest, Method::GET, "/api/v2/nodes", None)
            .await
            .0,
        StatusCode::OK
    );
}

/// Risk: nobody can manage the Hub any more, or a disabled person stays signed in.
#[tokio::test]
async fn last_admin_stays_and_a_disabled_person_is_signed_out() {
    let (hub, owner) = hub_with_owner().await;
    let (_, users) = call(&hub, &owner, Method::GET, "/api/v2/users", None).await;
    let owner_id = users[0]["id"].as_str().expect("owner id").to_owned();
    let path = format!("/api/v2/users/{owner_id}/disable");
    let (status, _) = call(&hub, &owner, Method::POST, &path, None).await;
    assert_eq!(status, StatusCode::CONFLICT);

    let second = json!({"username": "second", "role": "admin", "password": PASSWORD});
    let (_, second) = call(&hub, &owner, Method::POST, "/api/v2/users", Some(second)).await;
    let (_, session) = sign_in(&hub, "second", PASSWORD).await;
    let session = session["token"].as_str().expect("second session");
    let path = format!(
        "/api/v2/users/{}/disable",
        second["id"].as_str().expect("id")
    );
    assert_eq!(
        call(&hub, &owner, Method::POST, &path, None).await.0,
        StatusCode::OK
    );
    let (status, _) = call(&hub, session, Method::GET, "/api/v2/nodes", None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}
