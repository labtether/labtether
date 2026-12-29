//! Registration lifecycle, validation, bounded streaming, rate limiting, and routing tests.

use std::cell::Cell;
use std::rc::Rc;

use serde_json::{Value, json};

use labtether_push_relay::client_key;
use labtether_push_relay::encoding::sha256_hex;
use labtether_push_relay::registrations::{ALERT_TTL_SECONDS, LIVEACTIVITY_TTL_SECONDS};
use labtether_push_relay::validate::is_registration_id;

use super::fakes::{
    ChunkedBody, FakeLimiter, FakeRuntime, NOW_MS, call_public, fixture_token, json_request,
    make_env, parse_body, raw_request, register_token,
};

#[tokio::test]
async fn registration_stores_only_sha256_and_normalized_token_never_id() {
    let env = make_env();
    let rt = FakeRuntime::new();
    let token = fixture_token();
    let id = register_token(&env, &rt, &token.to_uppercase(), "alert", "production").await;

    assert!(is_registration_id(&id));
    let kv = rt.kv.borrow();
    let keys: Vec<&String> = kv.entries.keys().collect();
    let expected_key = format!("reg:{}", sha256_hex(id.as_bytes()));
    assert_eq!(keys, vec![&expected_key]);
    assert!(!kv.dump().contains(&id));

    let entry = kv.entries.get(&expected_key).unwrap();
    let stored: Value = serde_json::from_str(&entry.value).unwrap();
    assert_eq!(stored["token"], token);
    assert_eq!(stored["kind"], "alert");
    assert_eq!(stored["environment"], "production");
    assert_eq!(stored["created_at"], NOW_MS / 1000);
    assert_eq!(entry.expiration_ttl, ALERT_TTL_SECONDS);
}

#[tokio::test]
async fn live_activity_registrations_expire_after_one_day() {
    let env = make_env();
    let rt = FakeRuntime::new();
    register_token(&env, &rt, &fixture_token(), "liveactivity", "sandbox").await;
    let kv = rt.kv.borrow();
    let entry = kv.entries.values().next().unwrap();
    assert_eq!(entry.expiration_ttl, LIVEACTIVITY_TTL_SECONDS);
}

#[tokio::test]
async fn each_registration_gets_a_fresh_random_id() {
    let env = make_env();
    let rt = FakeRuntime::new();
    let tok = fixture_token();
    let first = register_token(&env, &rt, &tok, "alert", "production").await;
    let second = register_token(&env, &rt, &tok, "alert", "production").await;
    assert_ne!(first, second);
    assert_eq!(rt.kv.borrow().entries.len(), 2);
}

#[tokio::test]
async fn invalid_registration_input_is_refused_with_constant_error_shape() {
    let env = make_env();
    let rt = FakeRuntime::new();
    let tok = fixture_token();
    let cases = [
        (
            json!({ "token": "abc", "kind": "alert", "environment": "production" }),
            "token",
        ),
        (
            json!({ "token": "zz".repeat(32), "kind": "alert", "environment": "production" }),
            "token",
        ),
        (
            json!({ "token": "ab".repeat(101), "kind": "alert", "environment": "production" }),
            "token",
        ),
        (
            json!({ "token": tok, "kind": "voip", "environment": "production" }),
            "kind",
        ),
        (
            json!({ "token": tok, "kind": "alert", "environment": "development" }),
            "environment",
        ),
        (
            json!({ "token": tok, "kind": "alert", "environment": "production", "extra": 1 }),
            "body",
        ),
        (json!([tok]), "body"),
    ];
    for (body, field) in cases {
        let (req, slice) = json_request("/v1/registrations", "POST", Some(&body), &[]);
        let res = call_public(&req, &slice, &env, &rt).await;
        assert_eq!(res.status, 400);
        assert_eq!(
            parse_body(&res).unwrap(),
            json!({ "error": "invalid_request", "field": field })
        );
    }
    let (req, slice) = raw_request(
        "/v1/registrations",
        "POST",
        b"{nope",
        &[("content-type", "application/json")],
    );
    let broken = call_public(&req, &slice, &env, &rt).await;
    assert_eq!(broken.status, 400);
    assert_eq!(
        parse_body(&broken).unwrap(),
        json!({ "error": "invalid_json" })
    );
    assert_eq!(rt.kv.borrow().entries.len(), 0);
}

#[tokio::test]
async fn non_json_content_types_are_refused_before_body_read() {
    let env = make_env();
    let rt = FakeRuntime::new();
    let payload = json!({ "token": fixture_token(), "kind": "alert", "environment": "production" })
        .to_string();
    for ct in ["text/plain", "application/json; charset=utf-16", ""] {
        let headers: Vec<(&str, &str)> = if ct.is_empty() {
            vec![]
        } else {
            vec![("content-type", ct)]
        };
        let (req, slice) = raw_request("/v1/registrations", "POST", payload.as_bytes(), &headers);
        let res = call_public(&req, &slice, &env, &rt).await;
        assert_eq!(res.status, 415);
        assert_eq!(
            parse_body(&res).unwrap(),
            json!({ "error": "unsupported_media_type" })
        );
    }
}

#[tokio::test]
async fn bodies_over_8kib_are_refused_declared_or_streamed() {
    let env = make_env();
    let rt = FakeRuntime::new();
    let oversized = json!({ "token": fixture_token(), "pad": "x".repeat(12_000) }).to_string();
    let len_str = oversized.len().to_string();

    let (req, slice) = raw_request(
        "/v1/registrations",
        "POST",
        oversized.as_bytes(),
        &[
            ("content-type", "application/json"),
            ("content-length", &len_str),
        ],
    );
    let declared = call_public(&req, &slice, &env, &rt).await;
    assert_eq!(declared.status, 413);
    assert_eq!(
        parse_body(&declared).unwrap(),
        json!({ "error": "body_too_large" })
    );

    let (stream_req, _) = raw_request(
        "/v1/registrations",
        "POST",
        b"",
        &[("content-type", "application/json")],
    );
    let chunks: Vec<Vec<u8>> = oversized.as_bytes().chunks(1024).map(Vec::from).collect();
    let total_chunks = chunks.len();
    let chunks_read = Rc::new(Cell::new(0usize));
    let body = ChunkedBody {
        chunks,
        chunks_read: Rc::clone(&chunks_read),
    };
    let streamed = call_public(&stream_req, &body, &env, &rt).await;
    assert_eq!(streamed.status, 413);
    assert_eq!(
        parse_body(&streamed).unwrap(),
        json!({ "error": "body_too_large" })
    );
    assert!(chunks_read.get() < total_chunks, "stream must stop early");
    assert_eq!(rt.kv.borrow().entries.len(), 0);
}

#[tokio::test]
async fn registration_is_rate_limited_per_client_ip() {
    let env = make_env();
    let rt = FakeRuntime::new();
    *rt.register_limit.borrow_mut() = Some(FakeLimiter::with_limit(1));
    let payload = json!({ "token": fixture_token(), "kind": "alert", "environment": "production" });

    let (r1, b1) = json_request(
        "/v1/registrations",
        "POST",
        Some(&payload),
        &[("cf-connecting-ip", "198.51.100.7")],
    );
    assert_eq!(call_public(&r1, &b1, &env, &rt).await.status, 201);

    let limited = call_public(&r1, &b1, &env, &rt).await;
    assert_eq!(limited.status, 429);
    assert_eq!(
        parse_body(&limited).unwrap(),
        json!({ "error": "rate_limited" })
    );
    assert_eq!(limited.header("retry-after"), Some("60"));

    let (r2, b2) = json_request(
        "/v1/registrations",
        "POST",
        Some(&payload),
        &[("cf-connecting-ip", "198.51.100.8")],
    );
    assert_eq!(call_public(&r2, &b2, &env, &rt).await.status, 201);
    assert_eq!(
        rt.register_limit.borrow().as_ref().unwrap().keys,
        vec!["ip:198.51.100.7", "ip:198.51.100.7", "ip:198.51.100.8"]
    );
}

#[test]
fn ipv6_clients_share_one_rate_limit_key_per_64() {
    assert_eq!(
        client_key(Some("2001:db8:12:34::1")),
        "ip6:2001:db8:12:34::/64"
    );
    assert_eq!(
        client_key(Some("2001:0db8:0012:0034:aaaa:bbbb:cccc:dddd")),
        "ip6:2001:db8:12:34::/64"
    );
    assert_eq!(client_key(Some("2001:db8::1")), "ip6:2001:db8:0:0::/64");
    assert_ne!(
        client_key(Some("2001:db8:12:35::1")),
        client_key(Some("2001:db8:12:34::1"))
    );
}

#[tokio::test]
async fn delete_removes_registration_and_is_idempotent() {
    let env = make_env();
    let rt = FakeRuntime::new();
    let id = register_token(&env, &rt, &fixture_token(), "alert", "production").await;

    let (req, body) = json_request(&format!("/v1/registrations/{id}"), "DELETE", None, &[]);
    assert_eq!(call_public(&req, &body, &env, &rt).await.status, 204);
    assert_eq!(rt.kv.borrow().entries.len(), 0);

    assert_eq!(call_public(&req, &body, &env, &rt).await.status, 204);

    let (bad, body) = json_request("/v1/registrations/not-an-id", "DELETE", None, &[]);
    let res = call_public(&bad, &body, &env, &rt).await;
    assert_eq!(res.status, 400);
    assert_eq!(
        parse_body(&res).unwrap(),
        json!({ "error": "invalid_request", "field": "registration_id" })
    );
}

#[tokio::test]
async fn routing_health_unknown_wrong_methods_and_no_cors() {
    let env = make_env();
    let rt = FakeRuntime::new();

    let (req, body) = json_request("/v1/health", "GET", None, &[]);
    let health = call_public(&req, &body, &env, &rt).await;
    assert_eq!(health.status, 200);
    assert_eq!(parse_body(&health).unwrap(), json!({ "ok": true }));
    assert_eq!(health.header("cache-control"), Some("no-store"));

    let (req, body) = json_request("/v1/nope", "GET", None, &[]);
    let missing = call_public(&req, &body, &env, &rt).await;
    assert_eq!(missing.status, 404);
    assert_eq!(
        parse_body(&missing).unwrap(),
        json!({ "error": "not_found" })
    );

    let (req, body) = json_request("/v1/health/", "GET", None, &[]);
    assert_eq!(call_public(&req, &body, &env, &rt).await.status, 404);

    let (req, body) = json_request("/v1/push", "GET", None, &[]);
    let wrong = call_public(&req, &body, &env, &rt).await;
    assert_eq!(wrong.status, 405);
    assert_eq!(
        parse_body(&wrong).unwrap(),
        json!({ "error": "method_not_allowed" })
    );
    assert_eq!(wrong.header("allow"), Some("POST"));

    let (req, body) = json_request(
        "/v1/registrations",
        "OPTIONS",
        None,
        &[
            ("origin", "https://evil.example"),
            ("access-control-request-method", "POST"),
        ],
    );
    let preflight = call_public(&req, &body, &env, &rt).await;
    assert_eq!(preflight.status, 405);
    for name in preflight.headers.keys() {
        assert!(!name.starts_with("access-control-"));
    }
}
