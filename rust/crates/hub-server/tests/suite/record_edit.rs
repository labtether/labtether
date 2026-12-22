//! Changing everything that a person can add, and what the Hub refuses.

use http::{Method, StatusCode};
use labtether_hub_server::TestHub;
use serde_json::{Value, json};

use crate::group_targets::{HUB_TOKEN, SHARED, heartbeat, post};
use crate::http_calls::call;
use crate::record_kinds::{Kind, holds, kinds, on_version};

async fn get(hub: &TestHub, path: &str) -> Value {
    let (status, answer) = call(hub, HUB_TOKEN, Method::GET, path, None).await;
    assert_eq!(status, StatusCode::OK, "{path}: {answer}");
    answer
}

async fn hub() -> TestHub {
    let hub = TestHub::start(HUB_TOKEN, SHARED).await;
    for id in ["nas01", "nas02"] {
        assert_eq!(heartbeat(&hub, id, id).await.0, StatusCode::OK);
    }
    hub
}

async fn add(hub: &TestHub, kind: &Kind) -> (Value, String) {
    let (status, new) = post(hub, kind.path, kind.new.clone()).await;
    assert_eq!(status, StatusCode::CREATED, "{}: {new}", kind.path);
    let path = format!("{}/{}", kind.path, new["id"].as_str().expect("id"));
    (new, path)
}

/// Risk: of two people who change the same record, one loses the change without a word, a
/// refused change is half saved, or the refusal does not say which field is wrong.
#[tokio::test]
async fn a_change_is_saved_once_and_a_refusal_names_the_field() {
    let hub = hub().await;
    for kind in kinds() {
        let (new, path) = add(&hub, &kind).await;
        let listed = get(&hub, kind.list).await[0].clone();
        assert_eq!(listed.get("version"), new.get("version"), "{path}");

        let (bad, field) = &kind.refused;
        let bad = on_version(&new, bad);
        let (status, why) = call(&hub, HUB_TOKEN, Method::PATCH, &path, Some(bad)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{path}: {why}");
        assert_eq!(why["field"], *field, "{path}: {why}");
        assert_eq!(get(&hub, kind.list).await[0], listed, "{path}");

        let change = on_version(&new, &kind.change);
        let answer = call(&hub, HUB_TOKEN, Method::PATCH, &path, Some(change.clone())).await;
        assert_eq!(answer.0, StatusCode::OK, "{path}: {}", answer.1);
        let saved = get(&hub, kind.list).await[0].clone();
        let shown = if kind.area == "topology" {
            json!({"relationship_type": "replicates_to"})
        } else {
            kind.change.clone()
        };
        assert!(holds(&saved, &shown), "{path}: {saved}");

        let (status, why) = call(&hub, HUB_TOKEN, Method::PATCH, &path, Some(change)).await;
        if kind.area == "topology" {
            // Its id stands for what it is, so it has another one now.
            assert_eq!(status, StatusCode::NOT_FOUND, "{why}");
        } else {
            assert_eq!(status, StatusCode::CONFLICT, "{path}: {why}");
            assert_eq!(why["code"], "changed");
        }
        assert_eq!(get(&hub, kind.list).await[0], saved, "{path}");

        let path = format!("{}/{}", kind.path, saved["id"].as_str().expect("id"));
        let (status, why) = call(&hub, HUB_TOKEN, Method::DELETE, &path, None).await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{path}: {why}");
        assert_eq!(get(&hub, kind.list).await, json!([]), "{path}");
        let audit = get(&hub, "/api/v2/audit").await.to_string();
        assert!(audit.contains(kind.event), "{}: {audit}", kind.event);
    }
}

/// Risk: a key that may only read changes or deletes something.
#[tokio::test]
async fn a_change_needs_the_write_scope() {
    let hub = hub().await;
    let kinds = kinds();
    let scopes: Vec<String> = kinds.iter().map(|k| format!("{}:read", k.area)).collect();
    let key = json!({"name": "Reader", "role": "operator", "scopes": scopes});
    let (status, key) = post(&hub, "/api/v2/api-keys", key).await;
    assert_eq!(status, StatusCode::CREATED, "{key}");
    let key = key["secret"].as_str().expect("secret");
    for kind in kinds {
        let (new, path) = add(&hub, &kind).await;
        for method in [Method::PATCH, Method::DELETE] {
            let change = on_version(&new, &kind.change);
            let (status, _) = call(&hub, key, method, &path, Some(change)).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{path}");
        }
    }
    let check = &get(&hub, "/api/v2/synthetic-checks").await[0];
    let off = format!(
        "/api/v2/synthetic-checks/{}/disable",
        check["id"].as_str().expect("id")
    );
    let (status, _) = call(&hub, key, Method::POST, &off, None).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, turned) = call(&hub, HUB_TOKEN, Method::POST, &off, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(turned["state"], "off");
}

/// Risk: the secret of a webhook can be read again later, or a change of its name breaks it.
#[tokio::test]
async fn a_webhook_secret_is_shown_once() {
    let hub = hub().await;
    let kinds = kinds();
    let kind = kinds.iter().find(|kind| kind.area == "webhooks");
    let (new, path) = add(&hub, kind.expect("webhooks")).await;
    let secret = new["secret"].as_str().expect("the new secret").to_owned();
    assert!(secret.len() > 40, "{secret}");
    let rename = on_version(&new, &json!({"name": "Phone"}));
    let (_, renamed) = call(&hub, HUB_TOKEN, Method::PATCH, &path, Some(rename)).await;
    assert_eq!(renamed["has_secret"], true, "{renamed}");
    assert!(renamed.get("secret").is_none(), "{renamed}");
    let lists = [
        get(&hub, "/api/v2/webhooks").await,
        get(&hub, "/api/v2/audit").await,
    ];
    for list in lists {
        assert!(!list.to_string().contains(&secret), "{list}");
    }
    let again = on_version(&renamed, &json!({"make_secret": true}));
    let (_, again) = call(&hub, HUB_TOKEN, Method::PATCH, &path, Some(again)).await;
    let other = again["secret"].as_str().expect("another secret");
    assert_ne!(other, secret);
}

/// Risk: a webhook is saved for an address that the Hub never sends to, and nobody learns why
/// nothing arrives.
#[tokio::test]
async fn a_webhook_address_that_is_never_used_is_refused() {
    let hub = hub().await;
    let kinds = kinds();
    let kind = kinds.iter().find(|kind| kind.area == "webhooks");
    let kind = kind.expect("webhooks");
    let (new, path) = add(&hub, kind).await;
    for url in [
        "http://169.254.169.254/latest",
        "https://metadata.google.internal/",
    ] {
        let mut other = kind.new.clone();
        other["url"] = url.into();
        let (status, why) = post(&hub, kind.path, other).await;
        assert_eq!(
            (status, &why["field"]),
            (StatusCode::BAD_REQUEST, &json!("url"))
        );
        let change = on_version(&new, &json!({"url": url}));
        let (status, why) = call(&hub, HUB_TOKEN, Method::PATCH, &path, Some(change)).await;
        assert_eq!(
            (status, &why["field"]),
            (StatusCode::BAD_REQUEST, &json!("url"))
        );
    }
}
