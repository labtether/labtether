//! Wrong passwords and tokens have to wait, over HTTP and over TLS.

use std::sync::Arc;

use http::header::{CONTENT_TYPE, RETRY_AFTER};
use http::{Method, Request, StatusCode};
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper_util::client::legacy::Client;
use hyper_util::rt::TokioExecutor;
use labtether_hub_db::MemoryStore;
use labtether_hub_server::{AppState, TestHub, TrustedProxies};
use labtether_pq_crypto::pq_client_config;
use rustls_pki_types::ServerName;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;

use crate::http_calls::call;
use crate::pki::shared_test_pki;

const HUB_TOKEN: &str = "hub-api-token";
const PASSWORD: &str = "correct horse 42";
const LOGIN: &str = "/api/v2/auth/login";

/// Signs in and returns the status, the wait in seconds and the error text.
async fn sign_in(hub: &TestHub, name: &str, password: &str) -> (StatusCode, Option<u64>, Value) {
    let body = json!({"username": name, "password": password}).to_string();
    let request = Request::post(format!("{}{LOGIN}", hub.base_url()))
        .header(CONTENT_TYPE, "application/json")
        .body(Full::new(Bytes::from(body)))
        .expect("request");
    let client = Client::builder(TokioExecutor::new()).build_http();
    let answer = client.request(request).await.expect("answer");
    let wait = answer.headers().get(RETRY_AFTER).map(|value| {
        let text = value.to_str().expect("text");
        text.parse().expect("whole seconds")
    });
    let status = answer.status();
    let body = answer.into_body().collect().await.expect("body").to_bytes();
    let body: Value = serde_json::from_slice(&body).expect("json");
    (status, wait, body["error"].clone())
}

async fn audit(hub: &TestHub) -> Vec<Value> {
    let (_, list) = call(hub, HUB_TOKEN, Method::GET, "/api/v2/audit", None).await;
    list.as_array().expect("audit list").clone()
}

/// Risk: passwords can be guessed without end, an unknown name is refused in another way
/// than a known one, or the owner is refused although the Hub knows the address.
#[tokio::test]
async fn wrong_passwords_wait_the_same_for_known_and_unknown_names() {
    let hub = TestHub::start(HUB_TOKEN, "agent-token").await;
    let owner = json!({"username": "demo", "password": PASSWORD});
    let setup = "/api/v2/auth/setup";
    let (status, _) = call(&hub, HUB_TOKEN, Method::POST, setup, Some(owner)).await;
    assert_eq!(status, StatusCode::CREATED);

    let mut answers = Vec::new();
    for name in ["demo", "nobody"] {
        let mut seen = Vec::new();
        for _ in 0..5 {
            let (status, wait, error) = sign_in(&hub, name, "wrong password").await;
            assert_eq!((status, wait), (StatusCode::UNAUTHORIZED, None));
            seen.push(error);
        }
        // The right password has to wait too, or the wait would tell which one is right.
        let (status, wait, error) = sign_in(&hub, name, PASSWORD).await;
        assert_eq!((status, wait), (StatusCode::TOO_MANY_REQUESTS, Some(5)));
        seen.push(error);
        answers.push(seen);
    }
    assert_eq!(answers[0], answers[1]);
    assert_eq!(
        answers[0][5],
        "Too many wrong passwords. Try again in 5 seconds."
    );

    let entries = audit(&hub).await;
    let blocked = entries
        .iter()
        .find(|entry| entry["event_type"] == "auth.login.blocked" && entry["target"] == "demo");
    assert!(blocked.is_some(), "{entries:?}");
}

/// Risk: the token that sets up the Hub or joins a device can be guessed without end.
#[tokio::test]
async fn wrong_tokens_wait_on_every_route_that_takes_one() {
    let hub = TestHub::start(HUB_TOKEN, "agent-token").await;
    let enroll = |token: String| {
        json!({"enrollment_token": token, "asset_id": "nas01", "subject": "nas01",
            "fingerprint_sha256": "ab".repeat(32)})
    };
    let heartbeat = json!({"asset_id": "nas01", "type": "server", "name": "nas01",
        "source": "agent", "status": "online", "platform": "linux", "capabilities": []});
    let owner = json!({"username": "demo", "password": PASSWORD});
    let routes = [
        ("/api/v2/auth/setup", owner),
        ("/api/v2/agents/heartbeat", heartbeat),
        ("/api/v2/enrollment/enroll", enroll("last guess".to_owned())),
    ];
    for turn in 0..10 {
        let guess = format!("guess-{turn}");
        let (path, body) = &routes[turn % routes.len()];
        let body = if path.ends_with("enroll") {
            enroll(guess.clone())
        } else {
            body.clone()
        };
        let (status, _) = call(&hub, &guess, Method::POST, path, Some(body)).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{path}");
    }
    for (path, body) in routes {
        let (status, answer) = call(&hub, "last guess", Method::POST, path, Some(body)).await;
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{path}");
        assert_eq!(
            answer["error"],
            "Too many wrong tokens. Try again in 5 seconds."
        );
    }
    let entries = audit(&hub).await;
    let blocked = entries
        .iter()
        .find(|entry| entry["event_type"] == "auth.token.blocked");
    assert_eq!(blocked.expect("audit entry")["target"], "127.0.0.1");
}

/// Sends one HTTP/1.1 request over TLS and returns the whole answer.
async fn over_tls(hub: &TestHub, head: &str, body: &str) -> String {
    let tls = pq_client_config(shared_test_pki().roots(), true).expect("TLS config");
    let tcp = TcpStream::connect(hub.addr).await.expect("tcp");
    let name = ServerName::try_from("localhost").expect("name");
    let connector = TlsConnector::from(Arc::new(tls));
    let mut stream = connector.connect(name, tcp).await.expect("handshake");
    let length = body.len();
    let request = format!(
        "{head}\r\nHost: localhost\r\nConnection: close\r\nContent-Length: {length}\r\n\r\n{body}"
    );
    stream.write_all(request.as_bytes()).await.expect("send");
    let mut answer = Vec::new();
    // The Hub may close without the last TLS message.
    let _ = stream.read_to_end(&mut answer).await;
    String::from_utf8(answer).expect("text")
}

/// Risk: over TLS the Hub does not see who connects, so all people share one limit.
#[tokio::test]
async fn the_client_address_is_known_over_tls() {
    let pki = shared_test_pki();
    let hub = TestHub::start_pq_tls_with_certs(
        Arc::new(MemoryStore::new()),
        HUB_TOKEN,
        "agent-token",
        pki.server_certs(),
        pki.server_key(),
        true,
    )
    .await;
    let body = json!({"username": "demo", "password": "wrong password"}).to_string();
    let answer = over_tls(&hub, &format!("POST {LOGIN} HTTP/1.1"), &body).await;
    assert!(answer.starts_with("HTTP/1.1 401"), "{answer}");
    let head = format!("GET /api/v2/audit HTTP/1.1\r\nAuthorization: Bearer {HUB_TOKEN}");
    let audit = over_tls(&hub, &head, "").await;
    assert!(audit.contains("From 127.0.0.1."), "{audit}");
}

async fn sign_in_with_headers(
    hub: &TestHub,
    name: &str,
    password: &str,
    extra: &[(&str, &str)],
) -> StatusCode {
    let body = json!({"username": name, "password": password}).to_string();
    let mut builder = Request::post(format!("{}{LOGIN}", hub.base_url()))
        .header(CONTENT_TYPE, "application/json");
    for (k, v) in extra {
        builder = builder.header(*k, *v);
    }
    let request = builder.body(Full::new(Bytes::from(body))).expect("request");
    let client = Client::builder(TokioExecutor::new()).build_http();
    client.request(request).await.expect("answer").status()
}

/// Risk: spoofed forwarding headers bypass rate limiting when no trusted proxy is set, or
/// clients behind a trusted reverse proxy all share one address bucket.
#[tokio::test]
async fn trusted_proxies_isolate_clients_and_ignore_spoofed_headers_by_default() {
    // Default (no trusted proxies): X-Forwarded-For is ignored.
    let direct = TestHub::start(HUB_TOKEN, "agent-token").await;
    let status = sign_in_with_headers(
        &direct,
        "demo",
        "wrong",
        &[("x-forwarded-for", "203.0.113.50")],
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let entries = audit(&direct).await;
    assert_eq!(entries[0]["summary"], "From 127.0.0.1.");

    // Trusted proxy configured: right-to-left walks past 10.0.0.2 to find real client IPs.
    let proxies = TrustedProxies::parse("127.0.0.1, 10.0.0.0/8").expect("parse proxies");
    let state = AppState::with_tokens(HUB_TOKEN, "agent-token").with_trusted_proxies(proxies);
    let proxied = TestHub::start_with_state(state).await;

    // Exhaust per-address limit (10) for 203.0.113.10 using distinct usernames.
    for turn in 0..10 {
        let user = format!("user-{turn}");
        let status = sign_in_with_headers(
            &proxied,
            &user,
            "wrong",
            &[("x-forwarded-for", "198.51.100.99, 203.0.113.10, 10.0.0.2")],
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }
    let blocked = sign_in_with_headers(
        &proxied,
        "another",
        "wrong",
        &[("x-forwarded-for", "203.0.113.10, 10.0.0.2")],
    )
    .await;
    assert_eq!(blocked, StatusCode::TOO_MANY_REQUESTS);

    // Another client behind the same proxy is not blocked.
    let other = sign_in_with_headers(
        &proxied,
        "another",
        "wrong",
        &[("x-real-ip", "203.0.113.20")],
    )
    .await;
    assert_eq!(other, StatusCode::UNAUTHORIZED);

    let entries = audit(&proxied).await;
    assert!(entries.iter().any(|e| e["summary"] == "From 203.0.113.10."));
    assert!(entries.iter().any(|e| e["summary"] == "From 203.0.113.20."));
}
