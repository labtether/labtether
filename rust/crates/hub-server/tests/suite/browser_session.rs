//! Signing in with a browser over the Hub's own TLS.

use std::sync::Arc;

use http::{Method, StatusCode};
use labtether_client_core::sso::challenge_of;
use labtether_client_core::{HubClient, RawHttpHeader};
use labtether_hub_db::MemoryStore;
use labtether_hub_server::TestHub;
use labtether_hub_server::data_key::DataKey;
use serde_json::{Value, json};

use crate::fake_provider::FakeProvider;
use crate::http_calls::call;
use crate::people::{HUB_TOKEN, PASSWORD, app_code, create_owner, sign_in, turn_on};
use crate::pki::shared_test_pki;

/// Risk: the Hub does not notice that a request came over its own TLS. Then nobody signs in with
/// a browser from another computer, or a page without TLS passes for one of the Hub.
#[tokio::test]
async fn over_tls_only_the_https_page_signs_in() {
    let pki = shared_test_pki();
    let hub = TestHub::start_pq_tls_with_certs(
        Arc::new(MemoryStore::new()),
        "hub-token",
        "agent-token",
        pki.server_certs(),
        pki.server_key(),
        true,
    )
    .await;
    let password = "a long demo password";
    let auth = hub.state.auth();
    auth.seed_admin_user("demo", password).expect("account");
    let url = hub.base_url();
    let client = HubClient::with_root_certs(&url, None, pki.roots(), true).expect("client");
    let who = json!({"username": "demo", "password": password}).to_string();
    for (origin, expected) in [
        ("https://hub.example.test:8443", 200),
        ("http://hub.example.test:8443", 403),
        ("https://hub.example.test", 403),
    ] {
        let headers = [
            ("content-type", "application/json"),
            ("host", "hub.example.test:8443"),
            ("origin", origin),
            ("x-labtether-browser", "1"),
        ]
        .map(|(name, value)| RawHttpHeader {
            name: name.to_owned(),
            value: value.to_owned(),
        });
        let login = "/api/v2/auth/login";
        let answer = client
            .send_raw_request("POST", login, &headers, Some(who.as_bytes()), 1 << 16)
            .await
            .expect("answer");
        assert_eq!(answer.status, expected, "{origin}");
        let mut names = answer.headers.iter().map(|header| header.name.as_str());
        assert_eq!(names.any(|name| name == "set-cookie"), expected == 200);
    }
}

/// What a page of the Hub gets for a change, and whether the answer sets the cookie.
async fn from_page(hub: &TestHub, path: &str, body: Value) -> (u16, Value, bool) {
    let origin = format!("http://{}", hub.addr);
    let headers = [
        ("content-type", "application/json"),
        ("origin", origin.as_str()),
        ("x-labtether-browser", "1"),
    ]
    .map(|(name, value)| RawHttpHeader {
        name: name.to_owned(),
        value: value.to_owned(),
    });
    let body = body.to_string();
    let answer = HubClient::new(&origin, None)
        .expect("client")
        .send_raw_request("POST", path, &headers, Some(body.as_bytes()), 1 << 16)
        .await
        .expect("answer");
    let cookies = answer.headers.iter().any(|header| {
        header.name == "set-cookie" && header.value.starts_with("__Host-labtether-session=")
    });
    let body = serde_json::from_slice(&answer.body).unwrap_or_default();
    (answer.status, body, cookies)
}

/// Risk: a script in the page reads a session that came with a code or from the provider, or a
/// person with either of them cannot sign in with a browser at all.
#[tokio::test]
async fn a_code_and_a_provider_give_a_browser_only_the_cookie() {
    let provider = FakeProvider::start().await;
    let hub = TestHub::start(HUB_TOKEN, "agent-token").await;
    let key = data_encoding::BASE64.encode(&[7; 32]);
    hub.state.key().set(DataKey::parse(&key));
    create_owner(&hub, "demo").await;
    let session = sign_in(&hub, "demo").await;
    let (key, _) = turn_on(&hub, &session).await;

    let who = json!({"username": "demo", "password": PASSWORD});
    let (status, first, cookie) = from_page(&hub, "/api/v2/auth/login", who).await;
    assert_eq!((status, cookie), (200, false), "{first}");
    let code = json!({"challenge_token": first["challenge_token"], "code": app_code(&key, 0)});
    let (status, answer, cookie) = from_page(&hub, "/api/v2/auth/login/2fa", code).await;
    assert_eq!((status, cookie), (200, true), "{answer}");
    assert_eq!(answer["username"], "demo");
    assert!(answer.get("token").is_none());

    let settings = Some(provider.settings());
    let path = "/api/v2/settings/oidc";
    let (status, answer) = call(&hub, HUB_TOKEN, Method::PUT, path, settings).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let proof = "a-proof-that-only-this-test-knows-0123456789";
    let start = |redirect: String| {
        json!({"redirect_uri": redirect, "code_challenge": challenge_of(proof),
            "code_challenge_method": "S256"})
    };
    let path = "/api/v2/auth/oidc/start";
    let elsewhere = start("http://192.0.2.10/auth/oidc/callback".to_owned());
    assert_eq!(from_page(&hub, path, elsewhere).await.0, 400);
    let redirect = format!("http://{}/auth/oidc/callback", hub.addr);
    let (status, started, _) = from_page(&hub, path, start(redirect.clone())).await;
    assert_eq!(status, 200, "{started}");
    let page = started["auth_url"].as_str().expect("page");
    let claims = json!({"sub": "1", "preferred_username": "anna"});
    let finish = json!({"code": provider.approve(page, claims), "state": started["state"],
        "redirect_uri": redirect, "code_verifier": proof});
    let path = "/api/v2/auth/oidc/callback";
    let (status, answer, cookie) = from_page(&hub, path, finish).await;
    assert_eq!((status, cookie), (200, true), "{answer}");
    assert_eq!(answer["username"], "anna");
    assert!(answer.get("token").is_none());
}
