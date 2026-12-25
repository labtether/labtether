//! People who sign in, and the app with their codes.

use std::time::Duration;

use http::{Method, StatusCode};
use labtether_hub_core::auth::totp::code_at_time;
use labtether_hub_db::unix_now;
use labtether_hub_server::TestHub;
use serde_json::{Value, json};

use crate::http_calls::call;

pub const HUB_TOKEN: &str = "hub-api-token";
pub const PASSWORD: &str = "correct horse 42";

pub async fn post(hub: &TestHub, token: &str, path: &str, body: Value) -> (StatusCode, Value) {
    call(hub, token, Method::POST, path, Some(body)).await
}

pub async fn create_owner(hub: &TestHub, name: &str) {
    let body = json!({"username": name, "password": PASSWORD});
    let (status, answer) = post(hub, HUB_TOKEN, "/api/v2/auth/setup", body).await;
    assert_eq!(status, StatusCode::CREATED, "{answer}");
}

/// The first step of a sign-in.
pub async fn password(hub: &TestHub, name: &str, password: &str) -> (StatusCode, Value) {
    let body = json!({"username": name, "password": password});
    post(hub, "", "/api/v2/auth/login", body).await
}

/// Signs in without two-factor and returns the token.
pub async fn sign_in(hub: &TestHub, name: &str) -> String {
    let (status, answer) = password(hub, name, PASSWORD).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    answer["token"].as_str().expect("token").to_owned()
}

/// Both steps of a sign-in.
pub async fn sign_in_with_code(hub: &TestHub, name: &str, code: &str) -> (StatusCode, Value) {
    let (status, first) = password(hub, name, PASSWORD).await;
    assert_eq!((status, &first["token"]), (StatusCode::OK, &Value::Null));
    let body = json!({"challenge_token": first["challenge_token"], "code": code});
    post(hub, "", "/api/v2/auth/login/2fa", body).await
}

/// The code an app shows `steps` times 30 seconds from now.
pub fn app_code(key: &str, steps: i64) -> String {
    code_at_time(key, unix_now() + steps * 30).expect("key")
}

/// Turns two-factor sign-in on with the code before the current one. Returns the key and the
/// recovery codes.
pub async fn turn_on(hub: &TestHub, session: &str) -> (String, Vec<String>) {
    let body = json!({"password": PASSWORD});
    let (status, setup) = post(hub, session, "/api/v2/auth/2fa/setup", body).await;
    assert_eq!(status, StatusCode::OK, "{setup}");
    let key = setup["secret"].as_str().expect("key").to_owned();
    // The Hub takes the code before the current one, not older. Do not send it when the next
    // 30 seconds are about to start, or it is too old when it arrives.
    while unix_now() % 30 >= 28 {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let body = json!({"code": app_code(&key, -1)});
    let (status, answer) = post(hub, session, "/api/v2/auth/2fa/verify", body).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let codes = answer["recovery_codes"].as_array().expect("codes").iter();
    let codes = codes.map(|code| code.as_str().expect("code").to_owned());
    (key, codes.collect())
}

/// The audit entries for `action` as `(actor, outcome, detail)`, newest first.
pub async fn audit(hub: &TestHub, action: &str) -> Vec<(String, String, String)> {
    let (_, list) = call(hub, HUB_TOKEN, Method::GET, "/api/v2/audit", None).await;
    let text = |entry: &Value, name: &str| entry[name].as_str().unwrap_or_default().to_owned();
    let entries = list.as_array().expect("audit list").iter();
    let entries = entries.filter(|entry| entry["event_type"] == action);
    entries
        .map(|e| (text(e, "actor_id"), text(e, "decision"), text(e, "summary")))
        .collect()
}
