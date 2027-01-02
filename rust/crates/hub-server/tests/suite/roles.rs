//! Another role for an account, and what follows it at once.

use http::{Method, StatusCode};
use labtether_hub_server::TestHub;
use serde_json::{Value, json};

use crate::access_removal::operator;
use crate::automation_revocation::{
    add_schedule, add_webhook, receiver, schedule_enabled, seed_device, webhook_enabled,
};
use crate::http_calls::call;
use crate::people::{HUB_TOKEN, PASSWORD, audit, create_owner, post, sign_in};

async fn change(hub: &TestHub, token: &str, user: &str, role: &str) -> (StatusCode, Value) {
    let path = format!("/api/v2/users/{user}/role");
    call(hub, token, Method::PUT, &path, Some(json!({"role": role}))).await
}

async fn id_of(hub: &TestHub, session: &str) -> String {
    let (_, me) = call(hub, session, Method::GET, "/api/v2/auth/me", None).await;
    me["principal_id"].as_str().expect("id").to_owned()
}

async fn add_admin(hub: &TestHub, name: &str) -> (String, String) {
    let body = json!({"username": name, "role": "admin", "password": PASSWORD});
    let (status, user) = post(hub, HUB_TOKEN, "/api/v2/users", body).await;
    assert_eq!(status, StatusCode::CREATED, "{user}");
    let id = user["id"].as_str().expect("id").to_owned();
    (id, sign_in(hub, name).await)
}

async fn status_of(hub: &TestHub, token: &str, path: &str) -> StatusCode {
    call(hub, token, Method::GET, path, None).await.0
}

/// Risk: somebody who is no admin any more goes on as one in an open app, with an API key, or
/// through what they left running. `terminal.rs` has the same for an open shell.
#[tokio::test]
async fn a_lower_role_counts_at_once_everywhere() {
    let hub = TestHub::start(HUB_TOKEN, "agent-token").await;
    create_owner(&hub, "demo").await;
    let owner = sign_in(&hub, "demo").await;
    seed_device(&hub).await;
    let (anna, annas) = add_admin(&hub, "anna").await;
    let (_, others) = operator(&hub, "other").await;
    let body = json!({"name": "script", "role": "admin", "scopes": ["*"]});
    let (_, key) = post(&hub, &annas, "/api/v2/api-keys", body).await;
    let key = key["secret"].as_str().expect("key").to_owned();
    let (url, _received) = receiver().await;
    let schedule = add_schedule(&hub, &annas, "Annas job").await;
    let webhook = add_webhook(&hub, &key, "Annas hook", &url).await;
    let kept = add_schedule(&hub, &others, "Other job").await;
    let users = "/api/v2/users";
    assert_eq!(status_of(&hub, &key, users).await, StatusCode::OK);

    let (status, changed) = change(&hub, &owner, &anna, "operator").await;
    assert_eq!(
        (status, &changed["role"]),
        (StatusCode::OK, &json!("operator"))
    );
    for token in [&annas, &key] {
        assert_eq!(status_of(&hub, token, users).await, StatusCode::FORBIDDEN);
        assert_eq!(
            status_of(&hub, token, "/api/v2/nodes").await,
            StatusCode::OK
        );
        // Nobody takes their own role back, not with a key that was made as an admin either.
        let (status, _) = change(&hub, token, &anna, "admin").await;
        assert_eq!(status, StatusCode::FORBIDDEN);
    }
    // An operator may still run things.
    assert!(schedule_enabled(&hub, &schedule).await);
    assert!(webhook_enabled(&hub, &webhook).await);

    let (status, _) = change(&hub, &owner, &anna, "viewer").await;
    assert_eq!(status, StatusCode::OK);
    assert!(!schedule_enabled(&hub, &schedule).await);
    assert!(!webhook_enabled(&hub, &webhook).await);
    assert!(schedule_enabled(&hub, &kept).await);
    let run = format!("/api/v2/schedules/{schedule}/enable");
    for token in [&annas, &key] {
        let (status, _) = post(&hub, token, &run, json!({})).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
    }

    let entries = audit(&hub, "auth.user.role_changed").await;
    let said: Vec<(&str, &str)> = entries
        .iter()
        .map(|(who, _, what)| (&**who, &**what))
        .collect();
    assert_eq!(
        said,
        [
            ("demo", "anna is now viewer."),
            ("demo", "anna is now operator."),
        ]
    );
    let stopped = audit(&hub, "schedule.disable").await;
    assert_eq!(stopped[0].2, "Annas job: account is now a viewer");
}

/// Risk: nobody can manage the Hub any more: the last admin gives the role away, or two
/// admins take it from each other at the same moment.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn one_admin_always_stays() {
    let hub = TestHub::start(HUB_TOKEN, "agent-token").await;
    create_owner(&hub, "demo").await;
    let owner = sign_in(&hub, "demo").await;
    let demo = id_of(&hub, &owner).await;
    for token in [&*owner, HUB_TOKEN] {
        let (status, refused) = change(&hub, token, &demo, "operator").await;
        assert_eq!(status, StatusCode::CONFLICT, "{refused}");
    }
    let (anna, annas) = add_admin(&hub, "anna").await;
    let disable = format!("/api/v2/users/{anna}/disable");
    let enable = format!("/api/v2/users/{anna}/enable");
    // A disabled admin does not count.
    assert_eq!(
        post(&hub, &owner, &disable, json!({})).await.0,
        StatusCode::OK
    );
    assert_eq!(
        change(&hub, &owner, &demo, "viewer").await.0,
        StatusCode::CONFLICT
    );
    assert_eq!(
        post(&hub, &owner, &enable, json!({})).await.0,
        StatusCode::OK
    );
    drop(annas);

    for _ in 0..10 {
        let (one, other) = tokio::join!(
            change(&hub, HUB_TOKEN, &demo, "viewer"),
            change(&hub, HUB_TOKEN, &anna, "viewer"),
        );
        let mut both = [one.0, other.0];
        both.sort();
        assert_eq!(both, [StatusCode::OK, StatusCode::CONFLICT]);
        for user in [&demo, &anna] {
            let (status, _) = change(&hub, HUB_TOKEN, user, "admin").await;
            assert_eq!(status, StatusCode::OK);
        }
    }
    let (one, other) = tokio::join!(
        change(&hub, HUB_TOKEN, &demo, "viewer"),
        post(&hub, HUB_TOKEN, &disable, json!({})),
    );
    assert!(
        one.0 == StatusCode::CONFLICT || other.0 == StatusCode::CONFLICT,
        "{one:?} {other:?}"
    );
}

/// Risk: a missing role makes somebody a viewer, or a limited key makes an admin.
#[tokio::test]
async fn only_a_full_admin_names_a_real_role() {
    let hub = TestHub::start(HUB_TOKEN, "agent-token").await;
    create_owner(&hub, "demo").await;
    let owner = sign_in(&hub, "demo").await;
    let (anna, annas) = operator(&hub, "anna").await;
    for role in ["", "root", "owner"] {
        let (status, _) = change(&hub, &owner, &anna, role).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{role:?}");
    }
    let path = format!("/api/v2/users/{anna}/role");
    let (status, _) = call(&hub, &owner, Method::PUT, &path, Some(json!({}))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        change(&hub, &owner, "nobody", "viewer").await.0,
        StatusCode::NOT_FOUND
    );

    let mut tokens = vec![annas];
    for (role, scopes) in [
        ("admin", json!(["users:read", "users:write"])),
        ("operator", json!(["*"])),
    ] {
        let body = json!({"name": "script", "role": role, "scopes": scopes});
        let (_, key) = post(&hub, &owner, "/api/v2/api-keys", body).await;
        tokens.push(key["secret"].as_str().expect("key").to_owned());
    }
    for token in &tokens {
        let (status, _) = change(&hub, token, &anna, "admin").await;
        assert_eq!(status, StatusCode::FORBIDDEN);
    }
    let (_, me) = call(&hub, &tokens[0], Method::GET, "/api/v2/auth/me", None).await;
    assert_eq!(me["role"], "operator");
}
