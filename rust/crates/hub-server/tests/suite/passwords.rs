//! New passwords: a person's own, and the one an admin gives somebody who forgot theirs.

use http::{Method, StatusCode};
use labtether_hub_server::TestHub;
use labtether_hub_server::data_key::DataKey;
use serde_json::{Value, json};

use crate::access_removal::{open, operator, read_to_close};
use crate::http_calls::call;
use crate::people::{
    HUB_TOKEN, PASSWORD, app_code, audit, create_owner, password, post, sign_in, turn_on,
};

const OWN: &str = "/api/v2/auth/password";
const SESSIONS: &str = "/api/v2/auth/sessions";
const NEW: &str = "battery staple 43";

async fn start() -> TestHub {
    let hub = TestHub::start(HUB_TOKEN, "agent-token").await;
    let key = data_encoding::BASE64.encode(&[7; 32]);
    hub.state.key().set(DataKey::parse(&key));
    create_owner(&hub, "demo").await;
    hub
}

async fn is_open(hub: &TestHub, session: &str) -> bool {
    let (status, _) = call(hub, session, Method::GET, SESSIONS, None).await;
    status == StatusCode::OK
}

async fn set(hub: &TestHub, token: &str, user: &str, new: &str) -> (StatusCode, Value) {
    let path = format!("/api/v2/users/{user}/password");
    call(
        hub,
        token,
        Method::PUT,
        &path,
        Some(json!({"password": new})),
    )
    .await
}

async fn key_of(hub: &TestHub, session: &str, role: &str, scopes: Value) -> String {
    let body = json!({"name": "script", "role": role, "scopes": scopes});
    let (status, key) = post(hub, session, "/api/v2/api-keys", body).await;
    assert_eq!(status, StatusCode::CREATED, "{key}");
    key["secret"].as_str().expect("key").to_owned()
}

/// Risk: an app that somebody left open is enough to take an account over, a thief who is
/// signed in stays so after the change, or a person is thrown out of the app they use.
#[tokio::test]
async fn a_person_needs_the_current_password_and_ends_the_other_sign_ins() {
    let hub = start().await;
    let (here, elsewhere) = (sign_in(&hub, "demo").await, sign_in(&hub, "demo").await);
    let mut events = open(&hub, &elsewhere, "/api/v2/events/ws").await;

    for (current, new, status, field) in [
        (
            "wrong password",
            NEW,
            StatusCode::FORBIDDEN,
            "current_password",
        ),
        ("", NEW, StatusCode::FORBIDDEN, "current_password"),
        (PASSWORD, "short", StatusCode::BAD_REQUEST, "new_password"),
        (PASSWORD, "", StatusCode::BAD_REQUEST, "new_password"),
    ] {
        let body = json!({"current_password": current, "new_password": new});
        let refused = post(&hub, &here, OWN, body).await;
        assert_eq!((refused.0, &refused.1["field"]), (status, &json!(field)));
    }
    assert!(is_open(&hub, &elsewhere).await);

    let body = json!({"current_password": PASSWORD, "new_password": NEW});
    let (status, answer) = post(&hub, &here, OWN, body).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert!(is_open(&hub, &here).await);
    assert!(!is_open(&hub, &elsewhere).await);
    read_to_close(&mut events).await;
    assert_eq!(
        password(&hub, "demo", PASSWORD).await.0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(password(&hub, "demo", NEW).await.0, StatusCode::OK);
    let entries = audit(&hub, "auth.password.changed").await;
    let expected = ("demo".to_owned(), "applied".to_owned(), "demo".to_owned());
    assert_eq!(entries, [expected]);
}

/// Risk: an open app is a way to guess the password without end.
#[tokio::test]
async fn wrong_current_passwords_have_to_wait() {
    let hub = start().await;
    let session = sign_in(&hub, "demo").await;
    // Only an address that nobody signed in from before has to wait.
    let mut last = StatusCode::OK;
    for _ in 0..12 {
        let body = json!({"current_password": "wrong password", "new_password": NEW});
        last = post(&hub, &session, OWN, body).await.0;
    }
    assert_eq!(last, StatusCode::TOO_MANY_REQUESTS);
}

/// Risk: a leaked API key or the Hub's shared token takes over the account of a person. A key
/// carries the id of the person who made it.
#[tokio::test]
async fn keys_and_the_hub_token_cannot_change_an_own_password() {
    let hub = start().await;
    let session = sign_in(&hub, "demo").await;
    let key = key_of(&hub, &session, "admin", json!(["*"])).await;
    let (_, me) = call(&hub, &session, Method::GET, "/api/v2/auth/me", None).await;
    let me = me["principal_id"].as_str().expect("id").to_owned();

    for token in [&*key, HUB_TOKEN] {
        let body = json!({"current_password": PASSWORD, "new_password": NEW});
        assert_eq!(post(&hub, token, OWN, body).await.0, StatusCode::FORBIDDEN);
    }
    let body = json!({"current_password": PASSWORD, "new_password": NEW});
    assert_eq!(post(&hub, "", OWN, body).await.0, StatusCode::UNAUTHORIZED);
    // Nor by the way for other people, which asks for no current password.
    for token in [&*key, &*session] {
        assert_eq!(set(&hub, token, &me, NEW).await.0, StatusCode::CONFLICT);
    }
    assert_eq!(password(&hub, "demo", PASSWORD).await.0, StatusCode::OK);
}

/// Risk: an operator or a limited key gives itself a way into an admin's account, the old
/// password or an old sign-in still works, or the new password is in the log.
#[tokio::test]
async fn an_admin_gives_another_person_a_new_password() {
    let hub = start().await;
    let admin = sign_in(&hub, "demo").await;
    let (anna, annas) = operator(&hub, "anna").await;
    let (_, me) = call(&hub, &admin, Method::GET, "/api/v2/auth/me", None).await;
    let owner = me["principal_id"].as_str().expect("id").to_owned();
    let limited = key_of(&hub, &admin, "admin", json!(["users:read", "users:write"])).await;
    for token in [&*annas, &*limited] {
        assert_eq!(set(&hub, token, &owner, NEW).await.0, StatusCode::FORBIDDEN);
    }

    assert_eq!(
        set(&hub, &admin, &anna, "short").await.0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        set(&hub, &admin, "nobody", NEW).await.0,
        StatusCode::NOT_FOUND
    );
    assert!(is_open(&hub, &annas).await);
    let (status, answer) = set(&hub, &admin, &anna, NEW).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert!(!is_open(&hub, &annas).await);
    assert!(is_open(&hub, &admin).await);
    assert_eq!(
        password(&hub, "anna", PASSWORD).await.0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(password(&hub, "anna", NEW).await.0, StatusCode::OK);

    let entries = audit(&hub, "auth.user.password_reset").await;
    let expected = ("demo".to_owned(), "applied".to_owned(), "anna".to_owned());
    assert_eq!(entries, [expected]);
    let (_, log) = call(&hub, HUB_TOKEN, Method::GET, "/api/v2/audit", None).await;
    let log = log.to_string();
    assert!(!log.contains(NEW) && !log.contains("pbkdf2"), "{log}");
}

/// Risk: a new password from an admin takes the second step away, or somebody who typed the
/// old password just before still gets in with a code.
#[tokio::test]
async fn a_new_password_leaves_two_factor_on_and_ends_a_half_done_sign_in() {
    let hub = start().await;
    let admin = sign_in(&hub, "demo").await;
    let (anna, annas) = operator(&hub, "anna").await;
    let (key, _) = turn_on(&hub, &annas).await;
    let (_, half_done) = password(&hub, "anna", PASSWORD).await;
    assert_eq!(half_done["requires_2fa"], true);

    assert_eq!(set(&hub, &admin, &anna, NEW).await.0, StatusCode::OK);
    let code = |first: &Value| json!({"challenge_token": first["challenge_token"], "code": app_code(&key, 0)});
    let path = "/api/v2/auth/login/2fa";
    let (status, refused) = post(&hub, "", path, code(&half_done)).await;
    assert_eq!(
        (status, &refused["code"]),
        (StatusCode::BAD_REQUEST, &json!("start_again"))
    );
    let (_, first) = password(&hub, "anna", NEW).await;
    assert_eq!(first["requires_2fa"], true, "{first}");
    assert_eq!(post(&hub, "", path, code(&first)).await.0, StatusCode::OK);
}

/// Risk: a sign-in with the old password that was under way during the change survives it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn no_sign_in_with_the_old_password_outlives_the_change() {
    let hub = start().await;
    let admin = sign_in(&hub, "demo").await;
    let (anna, _) = operator(&hub, "anna").await;
    let old = async || password(&hub, "anna", PASSWORD).await;
    let (changed, a, b, c) = tokio::join!(set(&hub, &admin, &anna, NEW), old(), old(), old());
    assert_eq!(changed.0, StatusCode::OK);
    for (_, answer) in [a, b, c] {
        if let Some(session) = answer["token"].as_str() {
            assert!(!is_open(&hub, session).await);
        }
    }
}
