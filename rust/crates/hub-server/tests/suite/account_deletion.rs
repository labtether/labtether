//! Integration tests for self-service account deletion (`DELETE /api/v2/auth/account`).

use http::{Method, StatusCode};
use labtether_client_core::sso::{DESKTOP_REDIRECT_URI, challenge_of};
use labtether_client_core::{HubClient, RawHttpHeader};
use labtether_hub_server::TestHub;
use labtether_hub_server::data_key::DataKey;
use serde_json::{Value, json};

use crate::fake_provider::FakeProvider;
use crate::http_calls::call;
use crate::people::{HUB_TOKEN, PASSWORD, audit, create_owner, password, post, sign_in};

const RELAY_ID: &str = "AbCdEfGhIjKlMnOpQrStUvWxYz0123456789_-abcde";

/// Risk: wrong password bypasses deletion, sole active admin locks out the Hub, or deleted
/// user's sessions, API keys, push phones, Live Activities, or schedules/webhooks stay active.
#[tokio::test]
async fn self_service_account_deletion_enforces_password_sole_admin_and_full_revocation() {
    let hub = TestHub::start(HUB_TOKEN, "agent-token").await;
    create_owner(&hub, "owner").await;
    let owner_session = sign_in(&hub, "owner").await;

    // 1. Wrong password is refused with 403.
    let (st, err) = call(
        &hub,
        &owner_session,
        Method::DELETE,
        "/api/v2/auth/account",
        Some(json!({ "password": "wrong-password-here" })),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN, "{err}");
    assert_eq!(err["code"], "wrong_password");

    // 2. Sole remaining active admin is refused with 409 Conflict.
    let (st, err) = call(
        &hub,
        &owner_session,
        Method::DELETE,
        "/api/v2/auth/account",
        Some(json!({ "password": PASSWORD })),
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT, "{err}");
    let (st, _) = call(&hub, &owner_session, Method::GET, "/api/v2/auth/me", None).await;
    assert_eq!(st, StatusCode::OK, "sole admin session must stay active");

    // 3. Create a non-sole user (alice, operator) who owns a key, phone, Live Activity,
    //    schedule, and webhook.
    let (st, created_user) = post(
        &hub,
        &owner_session,
        "/api/v2/users",
        json!({
            "username": "alice",
            "display_name": "Alice",
            "role": "operator",
            "password": PASSWORD,
        }),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{created_user}");
    let alice_id = created_user["id"].as_str().expect("alice id").to_owned();
    let alice_session = sign_in(&hub, "alice").await;

    // Seed a device so alice can attach a schedule.
    let (st, _) = post(
        &hub,
        "agent-token",
        "/api/v2/agents/heartbeat",
        json!({
            "asset_id": "nas01",
            "name": "nas01",
            "status": "online",
            "platform": "linux",
            "capabilities": [],
        }),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // Owner creates an API key on alice's behalf? No, test alice's own admin key by promoting a
    // second admin `bob`, or test alice's schedule/webhook/phone/live-activity + second admin key!
    // Create a second admin `bob` who owns an API key so we verify API key revocation AND non-sole
    // admin deletion too.
    let (st, bob_user) = post(
        &hub,
        &owner_session,
        "/api/v2/users",
        json!({
            "username": "bob",
            "display_name": "Bob",
            "role": "admin",
            "password": PASSWORD,
        }),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{bob_user}");
    let bob_session = sign_in(&hub, "bob").await;

    let (st, created_key) = post(
        &hub,
        &bob_session,
        "/api/v2/api-keys",
        json!({
            "name": "bob-automation",
            "role": "admin",
            "scopes": ["*"],
        }),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{created_key}");
    let bob_api_key = created_key["secret"].as_str().expect("secret").to_owned();

    // Register push phone + Live Activity + schedule + webhook as bob.
    let (st, _) = post(
        &hub,
        &bob_session,
        "/api/v1/devices/register",
        json!({
            "device_id": "bob-iphone",
            "platform": "ios",
            "relay_registration_id": RELAY_ID,
            "bundle_id": "com.labtether.mobile",
        }),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, _) = call(
        &hub,
        &bob_session,
        Method::PUT,
        "/live-activities/incidents/inc-9/activities/act-bob",
        Some(json!({
            "device_id": "bob-iphone",
            "relay_registration_id": RELAY_ID,
            "bundle_id": "com.labtether.mobile",
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(hub.state.parity().live_activity_count(), 1);

    let (st, sched) = post(
        &hub,
        &bob_session,
        "/api/v2/schedules",
        json!({
            "name": "Bob nightly check",
            "cron_expr": "0 3 * * *",
            "command": "uptime",
            "targets": ["nas01"],
            "enabled": true,
        }),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{sched}");
    let sched_id = sched["id"].as_str().expect("sched id").to_owned();

    let (st, hook) = post(
        &hub,
        &bob_session,
        "/api/v2/webhooks",
        json!({
            "name": "Bob alerts",
            "url": "https://hooks.example.test/bob",
            "events": ["alert.firing"],
            "enabled": true,
        }),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{hook}");
    let hook_id = hook["id"].as_str().expect("hook id").to_owned();

    // 4. Bob deletes his own account via raw HTTP so we verify Set-Cookie clearing too.
    let client = HubClient::new(&hub.base_url(), None).expect("client");
    let body = json!({ "password": PASSWORD }).to_string();
    let del_resp = client
        .send_raw_request(
            "DELETE",
            "/api/v2/auth/account",
            &[
                RawHttpHeader {
                    name: "authorization".to_owned(),
                    value: format!("Bearer {bob_session}"),
                },
                RawHttpHeader {
                    name: "content-type".to_owned(),
                    value: "application/json".to_owned(),
                },
            ],
            Some(body.as_bytes()),
            16 * 1024,
        )
        .await
        .expect("delete account");
    assert_eq!(del_resp.status, 200);
    let del_json: Value = serde_json::from_slice(&del_resp.body).expect("json");
    assert_eq!(del_json["ok"], true);
    assert!(del_resp.headers.iter().any(|h| {
        h.name == "set-cookie" && h.value.contains("__Host-labtether-session=; Max-Age=0;")
    }));

    // 5. Verify full revocation of bob's session, API key, login, phone, Live Activity,
    //    schedule, webhook, and audit trail.
    let (st, _) = call(&hub, &bob_session, Method::GET, "/api/v2/auth/me", None).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);

    let (st, _) = call(&hub, &bob_api_key, Method::GET, "/api/v2/nodes", None).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);

    let (st, _) = password(&hub, "bob", PASSWORD).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);

    assert_eq!(hub.state.parity().live_activity_count(), 0);
    let (_, notify) = call(
        &hub,
        &owner_session,
        Method::GET,
        "/api/v2/notifications",
        None,
    )
    .await;
    assert_eq!(notify["phones"], 0);

    let (_, schedules) = call(&hub, &owner_session, Method::GET, "/api/v2/schedules", None).await;
    let bob_sched = schedules
        .as_array()
        .expect("schedules")
        .iter()
        .find(|s| s["id"] == sched_id)
        .expect("schedule present");
    assert_eq!(bob_sched["enabled"], false);

    let (_, webhooks) = call(&hub, &owner_session, Method::GET, "/api/v2/webhooks", None).await;
    let bob_hook = webhooks
        .as_array()
        .expect("webhooks")
        .iter()
        .find(|w| w["id"] == hook_id)
        .expect("webhook present");
    assert_eq!(bob_hook["enabled"], false);

    let events = audit(&hub, "account.delete").await;
    assert!(
        events
            .iter()
            .any(|(actor, outcome, _)| actor == "bob" && outcome == "applied"),
        "{events:?}"
    );

    // 6. Non-admin alice can also delete her own account cleanly.
    let (st, resp) = call(
        &hub,
        &alice_session,
        Method::DELETE,
        "/api/v2/auth/account",
        Some(json!({ "password": PASSWORD })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{resp}");
    assert_eq!(resp["ok"], true);
    let (st, _) = call(&hub, &alice_session, Method::GET, "/api/v2/auth/me", None).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    let _ = alice_id;
}

/// Risk: OIDC-only users without a local password cannot delete their own account.
#[tokio::test]
async fn oidc_only_user_can_delete_own_account_without_local_password() {
    let provider = FakeProvider::start().await;
    let hub = TestHub::start(HUB_TOKEN, "agent-token").await;
    let key = data_encoding::BASE64.encode(&[7; 32]);
    hub.state.key().set(DataKey::parse(&key));
    create_owner(&hub, "owner").await;

    let (st, _) = call(
        &hub,
        HUB_TOKEN,
        Method::PUT,
        "/api/v2/settings/oidc",
        Some(provider.settings()),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let verifier = "oidc-account-delete-verifier-0123456789abcdef";
    let (st, started) = post(
        &hub,
        "",
        "/api/v2/auth/oidc/start",
        json!({
            "redirect_uri": DESKTOP_REDIRECT_URI,
            "code_challenge": challenge_of(verifier),
            "code_challenge_method": "S256",
        }),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{started}");

    let auth_url = started["auth_url"].as_str().expect("auth_url");
    let code = provider.approve(
        auth_url,
        json!({ "sub": "oidc-sub-1", "preferred_username": "carol" }),
    );
    let (st, signed_in) = post(
        &hub,
        "",
        "/api/v2/auth/oidc/callback",
        json!({
            "code": code,
            "state": started["state"],
            "redirect_uri": DESKTOP_REDIRECT_URI,
            "code_verifier": verifier,
        }),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{signed_in}");
    let carol_session = signed_in["token"].as_str().expect("token").to_owned();

    // OIDC-only user deletes own account with empty body (confirmed session, no local password).
    let (st, resp) = call(
        &hub,
        &carol_session,
        Method::DELETE,
        "/api/v2/auth/account",
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{resp}");
    assert_eq!(resp["ok"], true);

    let (st, _) = call(&hub, &carol_session, Method::GET, "/api/v2/auth/me", None).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
}
