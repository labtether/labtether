//! Two-factor sign-in over HTTP.

use http::{Method, StatusCode};
use labtether_hub_server::TestHub;
use labtether_hub_server::data_key::DataKey;
use serde_json::{Value, json};

use crate::http_calls::call;
use crate::people::{
    HUB_TOKEN, PASSWORD, app_code, audit, create_owner, password, post, sign_in, sign_in_with_code,
    turn_on,
};

const TWO_FACTOR: &str = "/api/v2/auth/2fa";
const SESSIONS: &str = "/api/v2/auth/sessions";

async fn start() -> TestHub {
    let hub = TestHub::start(HUB_TOKEN, "agent-token").await;
    let key = data_encoding::BASE64.encode(&[7; 32]);
    hub.state.key().set(DataKey::parse(&key));
    create_owner(&hub, "demo").await;
    hub
}

async fn get(hub: &TestHub, token: &str, path: &str) -> (StatusCode, Value) {
    call(hub, token, Method::GET, path, None).await
}

/// Risk: the password alone signs somebody in, a code or recovery code works twice, the
/// first step tells who has two-factor sign-in, or an old session stays open.
#[tokio::test]
async fn a_code_is_needed_after_the_password_and_works_once() {
    let hub = start().await;
    let (here, elsewhere) = (sign_in(&hub, "demo").await, sign_in(&hub, "demo").await);

    // It is on only after the password and a right code.
    let body = json!({"password": "wrong password"});
    let (status, refusal) = post(&hub, &here, "/api/v2/auth/2fa/setup", body).await;
    assert_eq!(
        (status, &refusal["code"]),
        (StatusCode::FORBIDDEN, &json!("wrong_password"))
    );
    let body = json!({"password": PASSWORD});
    let (_, setup) = post(&hub, &here, "/api/v2/auth/2fa/setup", body).await;
    assert!(
        setup["uri"]
            .as_str()
            .expect("uri")
            .starts_with("otpauth://totp/LabTether:demo?")
    );
    let body = json!({"code": "000000"});
    let (status, _) = post(&hub, &here, "/api/v2/auth/2fa/verify", body).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(get(&hub, &here, TWO_FACTOR).await.1["enabled"], false);
    assert!(password(&hub, "demo", PASSWORD).await.1["token"].is_string());

    let (key, recovery) = turn_on(&hub, &here).await;
    assert_eq!(recovery.len(), 8);
    assert_eq!(
        get(&hub, &elsewhere, SESSIONS).await.0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        get(&hub, &here, TWO_FACTOR).await.1["recovery_codes_left"],
        8
    );

    let wrong = password(&hub, "demo", "wrong password").await;
    assert_eq!(wrong, password(&hub, "nobody", "wrong password").await);

    let code = app_code(&key, 0);
    let (status, signed_in) = sign_in_with_code(&hub, "demo", &code).await;
    assert_eq!(status, StatusCode::OK, "{signed_in}");
    let session = signed_in["token"].as_str().expect("token");
    assert_eq!(get(&hub, session, "/api/v2/nodes").await.0, StatusCode::OK);
    let (status, refusal) = sign_in_with_code(&hub, "demo", &code).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(
        refusal["error"],
        "This code was already used. Wait for the next one."
    );

    let code = recovery[3].to_uppercase();
    assert_eq!(
        sign_in_with_code(&hub, "demo", &code).await.0,
        StatusCode::OK
    );
    assert_eq!(
        sign_in_with_code(&hub, "demo", &code).await.0,
        StatusCode::FORBIDDEN
    );
    let logins = audit(&hub, "auth.login").await;
    assert!(logins.iter().any(|(who, outcome, detail)| {
        who == "demo" && outcome == "allowed" && detail == "With a recovery code. 7 left."
    }));

    // Turning it off needs both.
    for body in [
        json!({"password": PASSWORD, "code": "000000"}),
        json!({"password": "wrong password", "code": app_code(&key, 1)}),
    ] {
        let (status, _) = call(&hub, &here, Method::DELETE, TWO_FACTOR, Some(body)).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
    }
    let body = json!({"password": PASSWORD, "code": recovery[0]});
    let (status, answer) = call(&hub, &here, Method::DELETE, TWO_FACTOR, Some(body)).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(
        get(&hub, session, SESSIONS).await.0,
        StatusCode::UNAUTHORIZED
    );
    sign_in(&hub, "demo").await;
}

/// Risk: somebody who knows the password can try codes without end.
#[tokio::test]
async fn wrong_codes_have_to_wait() {
    let hub = start().await;
    let session = sign_in(&hub, "demo").await;
    let (_, recovery) = turn_on(&hub, &session).await;
    for _ in 0..5 {
        let (status, _) = sign_in_with_code(&hub, "demo", "aaaa-bbbb").await;
        assert_eq!(status, StatusCode::FORBIDDEN);
    }
    let (status, refusal) = sign_in_with_code(&hub, "demo", &recovery[0]).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    let error = refusal["error"].as_str().expect("sentence");
    assert!(
        error.starts_with("Too many wrong codes. Try again in "),
        "{error}"
    );
}

/// Risk: a person without their phone is locked out for good, somebody who is not an admin
/// resets others, or an admin gets around the code of their own account.
#[tokio::test]
async fn an_admin_resets_two_factor_for_another_person() {
    let hub = start().await;
    for (name, role) in [("anna", "admin"), ("viktor", "viewer")] {
        let body = json!({"username": name, "password": PASSWORD, "role": role});
        let (status, _) = post(&hub, HUB_TOKEN, "/api/v2/users", body).await;
        assert_eq!(status, StatusCode::CREATED);
    }
    let owner = sign_in(&hub, "demo").await;
    turn_on(&hub, &owner).await;
    let (_, users) = get(&hub, HUB_TOKEN, "/api/v2/users").await;
    let users = users.as_array().expect("users");
    let user = users
        .iter()
        .find(|user| user["username"] == "demo")
        .expect("demo");
    assert_eq!(user["two_factor"], true);
    let path = format!("/api/v2/users/{}/2fa", user["id"].as_str().expect("id"));

    let viewer = sign_in(&hub, "viktor").await;
    let reset = |token: String| {
        let (hub, path) = (&hub, &path);
        async move { call(hub, &token, Method::DELETE, path, None).await }
    };
    assert_eq!(reset(viewer).await.0, StatusCode::FORBIDDEN);
    assert_eq!(reset(owner).await.0, StatusCode::CONFLICT);
    assert_eq!(reset(sign_in(&hub, "anna").await).await.0, StatusCode::OK);
    sign_in(&hub, "demo").await;
    let entries = audit(&hub, "auth.2fa.reset").await;
    assert_eq!(entries, [("anna".into(), "applied".into(), "demo".into())]);
}

/// Risk: two-factor sign-in breaks API keys or the Hub token, or lets them act as a person.
#[tokio::test]
async fn tokens_and_keys_work_as_before() {
    let hub = start().await;
    let session = sign_in(&hub, "demo").await;
    let body = json!({"name": "scripts", "role": "admin", "scopes": ["*"]});
    let (_, key) = post(&hub, &session, "/api/v2/api-keys", body).await;
    let key = key["secret"].as_str().expect("secret");
    turn_on(&hub, &session).await;
    for token in [key, HUB_TOKEN] {
        assert_eq!(get(&hub, token, "/api/v2/nodes").await.0, StatusCode::OK);
        assert_eq!(get(&hub, token, TWO_FACTOR).await.0, StatusCode::FORBIDDEN);
        assert_eq!(get(&hub, token, SESSIONS).await.0, StatusCode::FORBIDDEN);
    }
}

/// Risk: a sign-in on a lost laptop cannot be ended, or one person ends another's.
#[tokio::test]
async fn a_person_ends_one_or_all_other_sign_ins() {
    let hub = start().await;
    let body = json!({"username": "anna", "password": PASSWORD, "role": "viewer"});
    post(&hub, HUB_TOKEN, "/api/v2/users", body).await;
    let mut mine = Vec::new();
    for _ in 0..3 {
        mine.push(sign_in(&hub, "demo").await);
    }
    let anna = sign_in(&hub, "anna").await;
    let (_, list) = get(&hub, &mine[0], SESSIONS).await;
    let list = list.as_array().expect("sessions");
    assert_eq!(list.len(), 3);
    let (_, elsewhere) = get(&hub, &mine[1], SESSIONS).await;
    let second = elsewhere.as_array().expect("sessions").iter();
    let second = second
        .filter(|one| one["current"] == true)
        .collect::<Vec<_>>();
    assert_eq!(second.len(), 1);
    let path = format!("{SESSIONS}/{}", second[0]["id"].as_str().expect("id"));
    assert_eq!(
        call(&hub, &anna, Method::DELETE, &path, None).await.0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        call(&hub, &mine[0], Method::DELETE, &path, None).await.0,
        StatusCode::OK
    );
    assert_eq!(
        get(&hub, &mine[1], SESSIONS).await.0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        call(&hub, &mine[0], Method::DELETE, SESSIONS, None).await.0,
        StatusCode::OK
    );
    assert_eq!(
        get(&hub, &mine[2], SESSIONS).await.0,
        StatusCode::UNAUTHORIZED
    );
    for token in [&mine[0], &anna] {
        assert_eq!(get(&hub, token, SESSIONS).await.0, StatusCode::OK);
    }
}
