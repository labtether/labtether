//! Push delivery, topic routing, dead-token deletion, rate limits, TTL refresh, and log privacy.

use std::collections::BTreeMap;

use serde_json::{Value, json};

use labtether_push_relay::runtime::{Env, OutboundResponse};

use super::fakes::{
    FakeRuntime, apns_error, broken_pem, call_public, fixture_token, json_request, make_env,
    parse_body, register_token,
};

fn alert_payload() -> Value {
    json!({
        "aps": {
            "alert": { "title": "Disk full", "body": "nas01 /data at 97%" },
            "sound": "default"
        },
        "alert_id": "al_42"
    })
}

fn live_activity_payload(pad_bytes: usize) -> Value {
    json!({
        "aps": {
            "event": "update",
            "timestamp": 1,
            "content-state": { "title": "x".repeat(pad_bytes) }
        }
    })
}

pub fn push_body(registration_id: &str, overrides: Value) -> Value {
    let mut base = json!({
        "registration_id": registration_id,
        "push_type": "alert",
        "priority": 10,
        "payload": alert_payload(),
    });
    if let (Some(dst), Some(src)) = (base.as_object_mut(), overrides.as_object()) {
        for (k, v) in src {
            dst.insert(k.clone(), v.clone());
        }
    }
    base
}

#[tokio::test]
async fn alert_push_reaches_production_host_with_required_headers() {
    let env = make_env();
    let rt = FakeRuntime::new();
    let tok = fixture_token();
    let id = register_token(&env, &rt, &tok, "alert", "production").await;

    let body = push_body(
        &id,
        json!({ "expiration": 1_800_000_000u64, "collapse_id": "al_42" }),
    );
    let (req, slice) = json_request("/v1/push", "POST", Some(&body), &[]);
    let res = call_public(&req, &slice, &env, &rt).await;

    assert_eq!(res.status, 200);
    assert_eq!(
        parse_body(&res).unwrap(),
        json!({ "ok": true, "apns_id": "6E1F2B3C-4D5E-6F70-8192-A3B4C5D6E7F8" })
    );
    let calls = rt.outbound_calls.borrow();
    assert_eq!(calls.len(), 1);
    let sent = &calls[0];
    assert_eq!(
        sent.url,
        format!("https://api.push.apple.com/3/device/{tok}")
    );
    assert_eq!(sent.method, "POST");
    let auth = sent.headers.get("authorization").unwrap();
    assert!(auth.starts_with("bearer "));
    assert_eq!(auth["bearer ".len()..].split('.').count(), 3);
    assert_eq!(
        sent.headers.get("apns-topic").map(String::as_str),
        Some("com.labtether.mobile")
    );
    assert_eq!(
        sent.headers.get("apns-push-type").map(String::as_str),
        Some("alert")
    );
    assert_eq!(
        sent.headers.get("apns-priority").map(String::as_str),
        Some("10")
    );
    assert_eq!(
        sent.headers.get("apns-expiration").map(String::as_str),
        Some("1800000000")
    );
    assert_eq!(
        sent.headers.get("apns-collapse-id").map(String::as_str),
        Some("al_42")
    );
    assert_eq!(sent.body, alert_payload().to_string());
}

#[tokio::test]
async fn sandbox_registrations_use_sandbox_host_and_omit_optional_headers() {
    let env = make_env();
    let rt = FakeRuntime::new();
    let tok = fixture_token();
    let id = register_token(&env, &rt, &tok, "alert", "sandbox").await;

    let body = push_body(
        &id,
        json!({
            "push_type": "background",
            "priority": 5,
            "payload": { "aps": { "content-available": 1 } }
        }),
    );
    let (req, slice) = json_request("/v1/push", "POST", Some(&body), &[]);
    assert_eq!(call_public(&req, &slice, &env, &rt).await.status, 200);

    let calls = rt.outbound_calls.borrow();
    let sent = &calls[0];
    assert_eq!(
        sent.url,
        format!("https://api.sandbox.push.apple.com/3/device/{tok}")
    );
    assert_eq!(
        sent.headers.get("apns-push-type").map(String::as_str),
        Some("background")
    );
    assert_eq!(
        sent.headers.get("apns-priority").map(String::as_str),
        Some("5")
    );
    assert!(!sent.headers.contains_key("apns-expiration"));
    assert!(!sent.headers.contains_key("apns-collapse-id"));
}

#[tokio::test]
async fn live_activity_pushes_use_liveactivity_topic_and_larger_cap() {
    let env = make_env();
    let rt = FakeRuntime::new();
    let id = register_token(&env, &rt, &fixture_token(), "liveactivity", "production").await;

    let body = push_body(
        &id,
        json!({ "push_type": "liveactivity", "priority": 10, "payload": live_activity_payload(4600) }),
    );
    let (req, slice) = json_request("/v1/push", "POST", Some(&body), &[]);
    assert_eq!(call_public(&req, &slice, &env, &rt).await.status, 200);
    assert_eq!(
        rt.outbound_calls.borrow()[0]
            .headers
            .get("apns-topic")
            .map(String::as_str),
        Some("com.labtether.mobile.push-type.liveactivity")
    );

    let oversized = push_body(
        &id,
        json!({ "push_type": "liveactivity", "priority": 10, "payload": live_activity_payload(5200) }),
    );
    let (req, slice) = json_request("/v1/push", "POST", Some(&oversized), &[]);
    let res = call_public(&req, &slice, &env, &rt).await;
    assert_eq!(res.status, 413);
    assert_eq!(
        parse_body(&res).unwrap(),
        json!({ "error": "payload_too_large", "field": "payload" })
    );
    assert_eq!(rt.outbound_calls.borrow().len(), 1);
}

#[tokio::test]
async fn alert_payloads_over_4096_bytes_refused_before_apns() {
    let env = make_env();
    let rt = FakeRuntime::new();
    let id = register_token(&env, &rt, &fixture_token(), "alert", "production").await;
    let body = push_body(
        &id,
        json!({ "payload": { "aps": { "alert": { "body": "x".repeat(4100) } } } }),
    );
    let (req, slice) = json_request("/v1/push", "POST", Some(&body), &[]);
    assert_eq!(call_public(&req, &slice, &env, &rt).await.status, 413);
    assert_eq!(rt.outbound_calls.borrow().len(), 0);
}

#[tokio::test]
async fn push_type_must_match_registration_kind_and_priority_rules() {
    let env = make_env();
    let rt = FakeRuntime::new();
    let alert_id = register_token(&env, &rt, &fixture_token(), "alert", "production").await;
    let act_id = register_token(&env, &rt, &fixture_token(), "liveactivity", "production").await;

    let body = push_body(
        &alert_id,
        json!({ "push_type": "liveactivity", "payload": live_activity_payload(10) }),
    );
    let (req, slice) = json_request("/v1/push", "POST", Some(&body), &[]);
    let res = call_public(&req, &slice, &env, &rt).await;
    assert_eq!(res.status, 400);
    assert_eq!(
        parse_body(&res).unwrap(),
        json!({ "error": "push_type_mismatch" })
    );

    let body = push_body(&act_id, json!({}));
    let (req, slice) = json_request("/v1/push", "POST", Some(&body), &[]);
    let res = call_public(&req, &slice, &env, &rt).await;
    assert_eq!(res.status, 400);
    assert_eq!(
        parse_body(&res).unwrap(),
        json!({ "error": "push_type_mismatch" })
    );

    let urgent_bg = push_body(
        &alert_id,
        json!({ "push_type": "background", "priority": 10, "payload": { "aps": { "content-available": 1 } } }),
    );
    let (req, slice) = json_request("/v1/push", "POST", Some(&urgent_bg), &[]);
    let res = call_public(&req, &slice, &env, &rt).await;
    assert_eq!(
        parse_body(&res).unwrap(),
        json!({ "error": "invalid_request", "field": "priority" })
    );

    for (overrides, field) in [
        (json!({ "priority": 1 }), "priority"),
        (json!({ "expiration": -1 }), "expiration"),
        (json!({ "expiration": 1.5 }), "expiration"),
        (json!({ "collapse_id": "x".repeat(65) }), "collapse_id"),
        (json!({ "collapse_id": "line\nbreak" }), "collapse_id"),
        (json!({ "payload": { "alert": "no aps" } }), "payload"),
        (json!({ "registration_id": "short" }), "registration_id"),
        (json!({ "topic": "com.other.app" }), "body"),
    ] {
        let body = push_body(&alert_id, overrides);
        let (req, slice) = json_request("/v1/push", "POST", Some(&body), &[]);
        let res = call_public(&req, &slice, &env, &rt).await;
        assert_eq!(res.status, 400);
        assert_eq!(
            parse_body(&res).unwrap(),
            json!({ "error": "invalid_request", "field": field })
        );
    }
    assert_eq!(rt.outbound_calls.borrow().len(), 0);
}

#[tokio::test]
async fn permanent_apns_rejections_delete_registration_and_answer_410() {
    for (status, reason) in [
        (410, "Unregistered"),
        (410, "ExpiredToken"),
        (400, "BadDeviceToken"),
        (400, "DeviceTokenNotForTopic"),
    ] {
        let env = make_env();
        let rt = FakeRuntime::new();
        let id = register_token(&env, &rt, &fixture_token(), "alert", "production").await;
        rt.set_outbound(move |_| Ok(apns_error(status, reason)));

        let body = push_body(&id, json!({}));
        let (req, slice) = json_request("/v1/push", "POST", Some(&body), &[]);
        let res = call_public(&req, &slice, &env, &rt).await;
        assert_eq!(res.status, 410);
        assert_eq!(
            parse_body(&res).unwrap(),
            json!({ "error": "unregistered" })
        );
        assert_eq!(rt.kv.borrow().entries.len(), 0);

        let after = call_public(&req, &slice, &env, &rt).await;
        assert_eq!(after.status, 404);
        assert_eq!(
            parse_body(&after).unwrap(),
            json!({ "error": "unknown_registration" })
        );
    }
}

#[tokio::test]
async fn other_apns_failures_keep_registration_and_relay_only_reason_code() {
    let env = make_env();
    let rt = FakeRuntime::new();
    let tok = fixture_token();
    let id = register_token(&env, &rt, &tok, "alert", "production").await;
    let body = push_body(&id, json!({}));
    let (req, slice) = json_request("/v1/push", "POST", Some(&body), &[]);

    rt.set_outbound(|_| Ok(apns_error(429, "TooManyRequests")));
    let throttled = call_public(&req, &slice, &env, &rt).await;
    assert_eq!(throttled.status, 502);
    assert_eq!(
        parse_body(&throttled).unwrap(),
        json!({ "error": "apns_error", "reason": "TooManyRequests" })
    );

    let odd_body = format!(r#"{{"reason":"<script>{tok}</script>"}}"#);
    rt.set_outbound(move |_| {
        Ok(OutboundResponse {
            status: 500,
            headers: BTreeMap::new(),
            body: odd_body.clone(),
        })
    });
    let odd = call_public(&req, &slice, &env, &rt).await;
    assert_eq!(odd.status, 502);
    assert_eq!(
        parse_body(&odd).unwrap(),
        json!({ "error": "apns_error", "reason": "Unknown" })
    );

    let err_tok = tok.clone();
    rt.set_outbound(move |_| {
        Err(format!(
            "fetch failed for https://api.push.apple.com/3/device/{err_tok}"
        ))
    });
    let unreachable = call_public(&req, &slice, &env, &rt).await;
    assert_eq!(unreachable.status, 502);
    assert_eq!(
        parse_body(&unreachable).unwrap(),
        json!({ "error": "apns_unreachable" })
    );
    assert_eq!(rt.kv.borrow().entries.len(), 1);
}

#[tokio::test]
async fn unknown_registrations_and_missing_apns_settings_refused_without_sending() {
    let env = make_env();
    let rt = FakeRuntime::new();
    let unknown_id = "A".repeat(43);
    let body = push_body(&unknown_id, json!({}));
    let (req, slice) = json_request("/v1/push", "POST", Some(&body), &[]);
    let unknown = call_public(&req, &slice, &env, &rt).await;
    assert_eq!(unknown.status, 404);
    assert_eq!(
        parse_body(&unknown).unwrap(),
        json!({ "error": "unknown_registration" })
    );

    let id = register_token(&env, &rt, &fixture_token(), "alert", "production").await;
    let reads_before = rt.kv.borrow().reads;
    let unconfigured_env = Env {
        apns_key_id: Some(String::new()),
        ..env.clone()
    };
    let body = push_body(&id, json!({}));
    let (req, slice) = json_request("/v1/push", "POST", Some(&body), &[]);
    let unconfigured = call_public(&req, &slice, &unconfigured_env, &rt).await;
    assert_eq!(unconfigured.status, 503);
    assert_eq!(
        parse_body(&unconfigured).unwrap(),
        json!({ "error": "not_configured" })
    );
    assert_eq!(rt.kv.borrow().reads, reads_before);

    let bad_key_env = Env {
        apns_private_key: Some(broken_pem()),
        ..env.clone()
    };
    let bad_key = call_public(&req, &slice, &bad_key_env, &rt).await;
    assert_eq!(bad_key.status, 503);
    assert_eq!(
        parse_body(&bad_key).unwrap(),
        json!({ "error": "not_configured" })
    );
    assert_eq!(rt.outbound_calls.borrow().len(), 0);
}
