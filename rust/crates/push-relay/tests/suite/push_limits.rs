//! Push rate-limiting (per registration and per caller IP), 30-day TTL refresh, and log privacy tests.

use serde_json::{Value, json};

use labtether_push_relay::runtime::Env;

use super::fakes::{
    FakeLimiter, FakeRuntime, NOW_MS, apns_error, apns_ok, broken_pem, call_public, fixture_token,
    json_request, make_env, parse_body, register_token,
};
use super::push::push_body;

#[tokio::test]
async fn pushes_are_rate_limited_per_registration_keyed_by_hash() {
    let env = make_env();
    let rt = FakeRuntime::new();
    *rt.push_limit.borrow_mut() = Some(FakeLimiter::with_limit(2));
    let id1 = register_token(&env, &rt, &fixture_token(), "alert", "production").await;
    let id2 = register_token(&env, &rt, &fixture_token(), "alert", "production").await;

    let mut statuses = Vec::new();
    for _ in 0..3 {
        let body = push_body(&id1, json!({}));
        let (req, slice) = json_request("/v1/push", "POST", Some(&body), &[]);
        statuses.push(call_public(&req, &slice, &env, &rt).await.status);
    }
    let body2 = push_body(&id2, json!({}));
    let (req2, slice2) = json_request("/v1/push", "POST", Some(&body2), &[]);
    statuses.push(call_public(&req2, &slice2, &env, &rt).await.status);
    assert_eq!(statuses, vec![200, 200, 429, 200]);

    for key in &rt.push_limit.borrow().as_ref().unwrap().keys {
        assert!(key.starts_with("push:reg:"));
        assert_eq!(key.len(), "push:reg:".len() + 64);
        assert!(!key.contains(&id1));
    }
}

#[tokio::test]
async fn pushes_are_rate_limited_per_client_ip_before_kv_lookup() {
    let env = make_env();
    let rt = FakeRuntime::new();
    *rt.push_ip_limit.borrow_mut() = Some(FakeLimiter::with_limit(2));
    let probe = |n: usize| format!("{n:A>43}");

    let mut statuses = Vec::new();
    for attempt in 0..3 {
        let body = push_body(&probe(attempt), json!({}));
        let (req, slice) = json_request(
            "/v1/push",
            "POST",
            Some(&body),
            &[("cf-connecting-ip", "198.51.100.7")],
        );
        statuses.push(call_public(&req, &slice, &env, &rt).await.status);
    }
    let reads_before = rt.kv.borrow().reads;
    let body9 = push_body(&probe(9), json!({}));
    let (req9, slice9) = json_request(
        "/v1/push",
        "POST",
        Some(&body9),
        &[("cf-connecting-ip", "198.51.100.7")],
    );
    let limited = call_public(&req9, &slice9, &env, &rt).await;
    assert_eq!(limited.status, 429);
    assert_eq!(
        parse_body(&limited).unwrap(),
        json!({ "error": "rate_limited" })
    );
    assert_eq!(limited.header("retry-after"), Some("60"));
    assert_eq!(rt.kv.borrow().reads, reads_before);

    let body10 = push_body(&probe(10), json!({}));
    let (req10, slice10) = json_request(
        "/v1/push",
        "POST",
        Some(&body10),
        &[("cf-connecting-ip", "198.51.100.8")],
    );
    statuses.push(call_public(&req10, &slice10, &env, &rt).await.status);
    assert_eq!(statuses, vec![404, 404, 429, 404]);
    assert!(
        rt.push_ip_limit
            .borrow()
            .as_ref()
            .unwrap()
            .keys
            .iter()
            .all(|k| k.starts_with("ip:"))
    );

    *rt.push_ip_limit.borrow_mut() = None;
    let body11 = push_body(&probe(11), json!({}));
    let (req11, slice11) = json_request("/v1/push", "POST", Some(&body11), &[]);
    let unbound = call_public(&req11, &slice11, &env, &rt).await;
    assert_eq!(unbound.status, 503);
    assert_eq!(
        parse_body(&unbound).unwrap(),
        json!({ "error": "not_configured" })
    );
}

#[tokio::test]
async fn alert_registrations_slide_expiry_at_most_once_per_30_days() {
    let env = make_env();
    let rt = FakeRuntime::new();
    let tok = fixture_token();
    let id = register_token(&env, &rt, &tok, "alert", "production").await;
    let writes_after_register = rt.kv.borrow().writes;

    rt.now_ms.set(NOW_MS + 86_400_000);
    let body = push_body(&id, json!({}));
    let (req, slice) = json_request("/v1/push", "POST", Some(&body), &[]);
    call_public(&req, &slice, &env, &rt).await;
    assert_eq!(rt.kv.borrow().writes, writes_after_register);

    let later = NOW_MS + 31 * 86_400_000;
    rt.now_ms.set(later);
    assert_eq!(call_public(&req, &slice, &env, &rt).await.status, 200);
    assert_eq!(rt.kv.borrow().writes, writes_after_register + 1);
    let kv = rt.kv.borrow();
    let stored: Value = serde_json::from_str(&kv.entries.values().next().unwrap().value).unwrap();
    assert_eq!(stored["refreshed_at"], later / 1000);
    assert_eq!(stored["token"], tok);
}

#[tokio::test]
async fn tokens_registration_ids_and_payloads_never_reach_logs() {
    let env = make_env();
    let rt = FakeRuntime::new();
    let tok = fixture_token();
    let id = register_token(&env, &rt, &tok, "alert", "production").await;
    let body = push_body(&id, json!({}));
    let (req, slice) = json_request("/v1/push", "POST", Some(&body), &[]);

    call_public(&req, &slice, &env, &rt).await;
    let err_tok = tok.clone();
    rt.set_outbound(move |_| Err(format!("boom {err_tok}")));
    call_public(&req, &slice, &env, &rt).await;
    rt.set_outbound(|_| Ok(apns_error(500, "InternalServerError")));
    call_public(&req, &slice, &env, &rt).await;
    let bad_env = Env {
        apns_private_key: Some(broken_pem()),
        ..env.clone()
    };
    call_public(&req, &slice, &bad_env, &rt).await;
    rt.set_outbound(|_| Ok(apns_error(410, "Unregistered")));
    call_public(&req, &slice, &env, &rt).await;

    rt.set_outbound(|_| Ok(apns_ok()));
    let output = rt.logs.borrow().join("\n");
    for secret in [tok.as_str(), id.as_str(), "nas01", "Disk full"] {
        assert!(!output.contains(secret), "secret leaked to logs");
    }
}
