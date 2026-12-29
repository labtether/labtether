//! Signed internal egress hop (`/_internal/apns`) security, anti-proxy, redirect, and fail-closed tests.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;

use serde_json::{Value, json};

use labtether_push_relay::apns::JwtCache;
use labtether_push_relay::egress::{EGRESS_PATH, forward_push, handle_egress};
use labtether_push_relay::handle_worker_fetch;
use labtether_push_relay::runtime::{
    BodyRead, BodyReader, BoxFuture, Env, IncomingRequest, OutboundRequest, OutboundResponse,
    SliceBody,
};

use super::fakes::{
    FakeRuntime, NOW_MS, fixture_token, json_request, make_env, parse_body, register_token,
};

const EGRESS_ORIGIN: &str = "https://labtether-push-relay.example.workers.dev";

fn transport_env() -> Env {
    Env {
        apns_egress_origin: Some(EGRESS_ORIGIN.to_owned()),
        apns_egress_secret: Some("a".repeat(64)),
        ..make_env()
    }
}

fn apple_url() -> String {
    format!(
        "https://api.sandbox.push.apple.com/3/device/{}",
        fixture_token()
    )
}

fn base_outbound() -> OutboundRequest {
    OutboundRequest {
        url: apple_url(),
        method: "POST".to_owned(),
        headers: BTreeMap::from([
            ("authorization".to_owned(), "bearer fixture".to_owned()),
            ("content-type".to_owned(), "application/json".to_owned()),
        ]),
        body: r#"{"aps":{}}"#.to_owned(),
        timeout_ms: 10_000,
    }
}

async fn signed_request(
    outbound: OutboundRequest,
    env: &Env,
    now_ms: i64,
) -> (IncomingRequest, SliceBody) {
    let rt = FakeRuntime::new();
    let captured: Rc<RefCell<Option<OutboundRequest>>> = Rc::new(RefCell::new(None));
    let cap_clone = Rc::clone(&captured);
    rt.set_outbound(move |req| {
        *cap_clone.borrow_mut() = Some(req);
        Ok(OutboundResponse {
            status: 200,
            headers: BTreeMap::new(),
            body: String::new(),
        })
    });
    forward_push(outbound, env, &rt, now_ms).await.unwrap();
    let cap = captured.borrow_mut().take().unwrap();
    (
        IncomingRequest {
            method: cap.method,
            url: cap.url,
            headers: cap.headers,
        },
        SliceBody(cap.body.into_bytes()),
    )
}

#[tokio::test]
async fn public_push_uses_signed_hop_preserves_limits_and_deletes_dead_token() {
    let env = transport_env();
    let rt = FakeRuntime::new();
    let id = register_token(&env, &rt, &fixture_token(), "alert", "sandbox").await;

    // Step 1: capture the signed hop sent by the custom-domain public fetch.
    let hop_req: Rc<RefCell<Option<OutboundRequest>>> = Rc::new(RefCell::new(None));
    let hop_capture = Rc::clone(&hop_req);
    let env_for_egress = env.clone();
    let apple_calls = Rc::new(Cell::new(0usize));
    let apple_calls_inner = Rc::clone(&apple_calls);
    let expected_apple = apple_url();

    // Execute the full two-hop flow: public worker -> signed egress -> Apple -> 400 BadDeviceToken -> 410.
    rt.set_outbound(move |req| {
        if req.url.starts_with(EGRESS_ORIGIN) {
            *hop_capture.borrow_mut() = Some(req.clone());
            // Synchronously run the egress handler on a local sub-runtime that checks Apple target.
            let inner_rt = FakeRuntime::new();
            let apple_target = expected_apple.clone();
            let counter = Rc::clone(&apple_calls_inner);
            inner_rt.set_outbound(move |apns_req| {
                counter.set(counter.get() + 1);
                assert_eq!(apns_req.url, apple_target);
                assert_eq!(
                    apns_req.headers.get("apns-topic").map(String::as_str),
                    Some("com.labtether.mobile")
                );
                Ok(OutboundResponse {
                    status: 400,
                    headers: BTreeMap::from([(
                        "content-type".to_owned(),
                        "application/json".to_owned(),
                    )]),
                    body: r#"{"reason":"BadDeviceToken"}"#.to_owned(),
                })
            });
            let incoming = IncomingRequest {
                method: req.method,
                url: req.url,
                headers: req.headers,
            };
            let body = SliceBody(req.body.into_bytes());
            let mut inner_cache = JwtCache::default();
            let resp = futures_lite_block_on(handle_worker_fetch(
                &incoming,
                &body,
                &env_for_egress,
                &inner_rt,
                &mut inner_cache,
            ));
            Ok(OutboundResponse {
                status: resp.status,
                headers: resp.headers,
                body: resp.body.unwrap_or_default(),
            })
        } else {
            panic!("public custom-domain push must not call Apple directly");
        }
    });

    let push_payload = json!({
        "registration_id": id,
        "push_type": "alert",
        "priority": 10,
        "payload": { "aps": { "alert": "test" } }
    });
    let (req, body) = json_request(
        "/v1/push",
        "POST",
        Some(&push_payload),
        &[("cf-connecting-ip", "192.0.2.10")],
    );
    let mut cache = JwtCache::default();
    let resp = handle_worker_fetch(&req, &body, &env, &rt, &mut cache).await;

    assert_eq!(resp.status, 410);
    assert_eq!(
        parse_body(&resp).unwrap(),
        json!({ "error": "unregistered" })
    );
    assert!(hop_req.borrow().is_some());
    assert_eq!(apple_calls.get(), 1);
    assert_eq!(rt.kv.borrow().entries.len(), 0);
    assert_eq!(
        rt.push_ip_limit.borrow().as_ref().unwrap().keys,
        vec!["ip:192.0.2.10"]
    );
    assert_eq!(rt.push_limit.borrow().as_ref().unwrap().keys.len(), 1);
}

#[tokio::test]
async fn unsigned_tampered_expired_wrong_host_and_delayed_envelopes_never_reach_apple() {
    let env = transport_env();
    let rt = FakeRuntime::new();
    let calls = Rc::new(Cell::new(0usize));
    let c = Rc::clone(&calls);
    rt.set_outbound(move |_| {
        c.set(c.get() + 1);
        Ok(OutboundResponse {
            status: 200,
            headers: BTreeMap::new(),
            body: String::new(),
        })
    });
    let url = format!("{EGRESS_ORIGIN}{EGRESS_PATH}");

    // Unsigned
    let unsigned = IncomingRequest {
        method: "POST".to_owned(),
        url: url.clone(),
        headers: BTreeMap::new(),
    };
    assert_eq!(
        handle_egress(&unsigned, &SliceBody(Vec::new()), &env, &rt)
            .await
            .status,
        403
    );

    // Tampered body
    let (signed_req, signed_body) = signed_request(base_outbound(), &env, NOW_MS).await;
    let mut tampered: Value = serde_json::from_slice(&signed_body.0).unwrap();
    tampered["body"] = json!(r#"{"aps":{"alert":"changed"}}"#);
    assert_eq!(
        handle_egress(
            &signed_req,
            &SliceBody(tampered.to_string().into_bytes()),
            &env,
            &rt,
        )
        .await
        .status,
        403
    );

    // Expired
    let (exp_req, exp_body) = signed_request(base_outbound(), &env, NOW_MS - 31_000).await;
    assert_eq!(
        handle_egress(&exp_req, &exp_body, &env, &rt).await.status,
        400
    );

    // Wrong host
    let mut wrong_host = signed_req.clone();
    wrong_host.url = format!("https://push.example.test{EGRESS_PATH}");
    assert_eq!(
        handle_egress(&wrong_host, &signed_body, &env, &rt)
            .await
            .status,
        404
    );

    // Delayed body stream: clock advances past expiry while reading body.
    struct AdvancingBody<'a> {
        bytes: Vec<u8>,
        clock: &'a Cell<i64>,
        advance_ms: i64,
    }
    impl BodyReader for AdvancingBody<'_> {
        fn read_bounded(&self, _max_bytes: usize) -> BoxFuture<'_, Result<BodyRead, String>> {
            self.clock.set(self.clock.get() + self.advance_ms);
            let bytes = self.bytes.clone();
            Box::pin(async move { Ok(BodyRead::Bytes(bytes)) })
        }
    }
    let delayed = AdvancingBody {
        bytes: signed_body.0.clone(),
        clock: &rt.now_ms,
        advance_ms: 31_000,
    };
    assert_eq!(
        handle_egress(&signed_req, &delayed, &env, &rt).await.status,
        400
    );
    assert_eq!(calls.get(), 0);
}

#[tokio::test]
async fn signed_envelopes_cannot_target_other_hosts_or_override_headers_and_limits() {
    let env = transport_env();
    let rt = FakeRuntime::new();
    let calls = Rc::new(Cell::new(0usize));
    let c = Rc::clone(&calls);
    rt.set_outbound(move |_| {
        c.set(c.get() + 1);
        Ok(OutboundResponse {
            status: 200,
            headers: BTreeMap::new(),
            body: String::new(),
        })
    });

    let bad_cases = [
        OutboundRequest {
            url: "https://example.test/3/device/aa".to_owned(),
            ..base_outbound()
        },
        OutboundRequest {
            url: "https://api.sandbox.push.apple.com:2197/3/device/aa".to_owned(),
            ..base_outbound()
        },
        OutboundRequest {
            url: "https://user:pass@api.sandbox.push.apple.com/3/device/aa".to_owned(),
            ..base_outbound()
        },
        OutboundRequest {
            url: format!("{}?redirect=1", apple_url()),
            ..base_outbound()
        },
        OutboundRequest {
            url: format!("{}f", apple_url()),
            ..base_outbound()
        },
        OutboundRequest {
            method: "DELETE".to_owned(),
            ..base_outbound()
        },
        OutboundRequest {
            headers: BTreeMap::from([
                ("authorization".to_owned(), "bearer fixture".to_owned()),
                ("content-type".to_owned(), "application/json".to_owned()),
                ("host".to_owned(), "example.test".to_owned()),
            ]),
            ..base_outbound()
        },
        OutboundRequest {
            body: "x".repeat(5121),
            ..base_outbound()
        },
    ];
    for case in bad_cases {
        let (req, body) = signed_request(case, &env, NOW_MS).await;
        assert_eq!(handle_egress(&req, &body, &env, &rt).await.status, 400);
    }
    assert_eq!(calls.get(), 0);

    // Large JSON-escaped payload still fitting under 5120 raw bytes succeeds.
    let large = OutboundRequest {
        body: json!({ "aps": { "alert": "\"".repeat(2400) } }).to_string(),
        ..base_outbound()
    };
    let (req, body) = signed_request(large, &env, NOW_MS).await;
    assert_eq!(handle_egress(&req, &body, &env, &rt).await.status, 200);
    assert_eq!(calls.get(), 1);
}

#[tokio::test]
async fn redirects_rejected_and_transport_failures_leak_no_private_text() {
    let env = transport_env();
    let rt = FakeRuntime::new();

    // Redirect on forward_push
    rt.set_outbound(|_| {
        Ok(OutboundResponse {
            status: 307,
            headers: BTreeMap::from([("location".to_owned(), "https://example.test/".to_owned())]),
            body: String::new(),
        })
    });
    let err = forward_push(base_outbound(), &env, &rt, NOW_MS)
        .await
        .err()
        .expect("redirect must fail");
    assert!(err.contains("connection failed"));

    // Network error on handle_egress must never log or echo secret/URL.
    let (req, body) = signed_request(base_outbound(), &env, NOW_MS).await;
    let secret = env.apns_egress_secret.clone().unwrap();
    let target = apple_url();
    rt.set_outbound(move |_| Err(format!("network failed for {target} with {secret}")));
    let failed = handle_egress(&req, &body, &env, &rt).await;
    assert_eq!(failed.status, 502);
    assert_eq!(
        parse_body(&failed).unwrap(),
        json!({ "error": "apns_unreachable" })
    );
    assert!(rt.logs.borrow().is_empty());

    // Redirect from Apple on handle_egress -> 502.
    rt.set_outbound(|_| {
        Ok(OutboundResponse {
            status: 307,
            headers: BTreeMap::from([("location".to_owned(), "https://example.test/".to_owned())]),
            body: String::new(),
        })
    });
    let rejected = handle_egress(&req, &body, &env, &rt).await;
    assert_eq!(rejected.status, 502);
}

#[tokio::test]
async fn missing_transport_config_fails_closed_while_health_stays_available() {
    let env = make_env();
    let rt = FakeRuntime::new();
    let mut cache = JwtCache::default();

    let (health_req, health_body) = json_request("/v1/health", "GET", None, &[]);
    assert_eq!(
        handle_worker_fetch(&health_req, &health_body, &env, &rt, &mut cache)
            .await
            .status,
        200
    );

    let (push_req, push_body) = json_request("/v1/push", "POST", Some(&json!({})), &[]);
    let res = handle_worker_fetch(&push_req, &push_body, &env, &rt, &mut cache).await;
    assert_eq!(res.status, 503);
    assert_eq!(
        parse_body(&res).unwrap(),
        json!({ "error": "not_configured" })
    );

    let internal = IncomingRequest {
        method: "POST".to_owned(),
        url: format!("{EGRESS_ORIGIN}{EGRESS_PATH}"),
        headers: BTreeMap::new(),
    };
    assert_eq!(
        handle_egress(&internal, &SliceBody(Vec::new()), &Env::default(), &rt)
            .await
            .status,
        503
    );
}

/// Polls an immediately-ready local future (all FakeRuntime futures resolve synchronously).
fn futures_lite_block_on<F: std::future::Future>(future: F) -> F::Output {
    use std::pin::pin;
    use std::task::{Context, Poll, Waker};
    let waker = Waker::noop();
    let mut cx = Context::from_waker(waker);
    match pin!(future).poll(&mut cx) {
        Poll::Ready(v) => v,
        Poll::Pending => panic!("FakeRuntime future unexpectedly returned Pending"),
    }
}
