//! Single sign-on with a provider that follows the rules, and with one that does not.

use http::{Method, StatusCode};
use labtether_client_core::sso::{DESKTOP_REDIRECT_URI, challenge_of};
use labtether_hub_server::TestHub;
use labtether_hub_server::data_key::DataKey;
use serde_json::{Value, json};

use crate::fake_provider::{CLIENT_SECRET, FakeProvider};
use crate::http_calls::call;
use crate::people::{HUB_TOKEN, audit, create_owner, post, sign_in};

const SETTINGS: &str = "/api/v2/settings/oidc";
const START: &str = "/api/v2/auth/oidc/start";
const FINISH: &str = "/api/v2/auth/oidc/callback";
const VERIFIER: &str = "a-proof-that-only-this-test-knows-0123456789";

async fn start(provider: &FakeProvider) -> TestHub {
    let hub = TestHub::start(HUB_TOKEN, "agent-token").await;
    let key = data_encoding::BASE64.encode(&[7; 32]);
    hub.state.key().set(DataKey::parse(&key));
    create_owner(&hub, "demo").await;
    save(&hub, provider.settings()).await;
    hub
}

async fn save(hub: &TestHub, settings: Value) {
    let (status, answer) = call(hub, HUB_TOKEN, Method::PUT, SETTINGS, Some(settings)).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert!(!answer.to_string().contains(CLIENT_SECRET));
}

async fn begin(hub: &TestHub) -> (String, String) {
    let body = json!({"redirect_uri": DESKTOP_REDIRECT_URI,
        "code_challenge": challenge_of(VERIFIER), "code_challenge_method": "S256"});
    let (status, started) = post(hub, "", START, body).await;
    assert_eq!(status, StatusCode::OK, "{started}");
    let text = |name: &str| started[name].as_str().expect("text").to_owned();
    (text("auth_url"), text("state"))
}

async fn finish(hub: &TestHub, code: &str, state: &str) -> (StatusCode, Value) {
    let body = json!({"code": code, "state": state, "redirect_uri": DESKTOP_REDIRECT_URI,
        "code_verifier": VERIFIER});
    post(hub, "", FINISH, body).await
}

/// A whole sign-in of a person whose ID token says `claims`.
async fn sso(hub: &TestHub, provider: &FakeProvider, claims: Value) -> (StatusCode, Value) {
    let (page, state) = begin(hub).await;
    let code = provider.approve(&page, claims);
    finish(hub, &code, &state).await
}

/// Risk: an address from another person's provider account opens somebody's account here, a
/// role taken away at the provider stays, or a disabled person gets in.
#[tokio::test]
async fn people_are_known_by_subject_and_follow_their_role_at_the_provider() {
    let provider = FakeProvider::start().await;
    let hub = start(&provider).await;
    let anna = |groups: Value| {
        json!({"sub": "1", "preferred_username": "anna", "email": "anna@example.com",
            "groups": groups})
    };
    let (status, first) = sso(&hub, &provider, anna(json!(["homelab-admins"]))).await;
    assert_eq!(status, StatusCode::OK, "{first}");
    assert_eq!(
        (&first["username"], &first["role"]),
        (&json!("anna"), &json!("admin"))
    );
    let token = first["token"].as_str().expect("token");
    let users = || call(&hub, token, Method::GET, "/api/v2/users", None);
    assert_eq!(users().await.0, StatusCode::OK);

    // Same names, other person. And the owner's name does not open the owner's account.
    let mut other = anna(json!([]));
    other["sub"] = json!("2");
    let (_, second) = sso(&hub, &provider, other).await;
    assert_eq!(
        (&second["username"], &second["role"]),
        (&json!("anna-2"), &json!("viewer"))
    );
    let claims = json!({"sub": "3", "preferred_username": "demo"});
    assert_eq!(sso(&hub, &provider, claims).await.1["username"], "demo-2");

    // The session that is already open loses the role too.
    let (_, again) = sso(&hub, &provider, anna(json!(["homelab-ops"]))).await;
    assert_eq!(
        (&again["user_id"], &again["role"]),
        (&first["user_id"], &json!("operator"))
    );
    assert_eq!(users().await.0, StatusCode::FORBIDDEN);
    let changes = audit(&hub, "auth.user.role_changed").await;
    assert_eq!(changes[0].2, "anna is now operator, as at the provider.");

    // Their password and role are at the provider, so nobody sets them here.
    let id = first["user_id"].as_str().expect("id");
    for (what, body) in [
        ("password", json!({"password": "battery staple 43"})),
        ("role", json!({"role": "admin"})),
    ] {
        let path = format!("/api/v2/users/{id}/{what}");
        let (status, refused) = call(&hub, HUB_TOKEN, Method::PUT, &path, Some(body)).await;
        assert_eq!(status, StatusCode::CONFLICT, "{refused}");
    }
    let body = json!({"current_password": "", "new_password": "battery staple 43"});
    let (status, refused) = post(&hub, token, "/api/v2/auth/password", body).await;
    assert_eq!(status, StatusCode::CONFLICT, "{refused}");
    let (_, mine) = call(&hub, token, Method::GET, "/api/v2/auth/2fa", None).await;
    assert_eq!(mine["has_password"], false);

    let path = format!(
        "/api/v2/users/{}/disable",
        first["user_id"].as_str().expect("id")
    );
    let (status, user) = post(&hub, HUB_TOKEN, &path, json!({})).await;
    assert_eq!(
        (status, &user["auth_provider"]),
        (StatusCode::OK, &json!("oidc"))
    );
    let (status, refusal) = sso(&hub, &provider, anna(json!([]))).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(refusal["error"], "This account is disabled. Ask an admin.");

    let mut closed = provider.settings();
    closed["auto_provision"] = json!(false);
    save(&hub, closed).await;
    let (status, refusal) = sso(&hub, &provider, json!({"sub": "4"})).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(
        refusal["error"],
        "There is no account on this Hub for you. Ask an admin."
    );
    assert_eq!(
        sso(&hub, &provider, json!({"sub": "2"})).await.0,
        StatusCode::OK
    );
}

/// Risk: a forged or borrowed token, or a code that somebody caught, signs them in.
#[tokio::test]
async fn forged_borrowed_and_reused_answers_are_refused() {
    let provider = FakeProvider::start().await;
    let hub = start(&provider).await;
    for (claims, sentence) in [
        (
            json!({"nonce": "of another sign-in"}),
            "The provider's answer belongs to another sign-in.",
        ),
        (
            json!({"aud": "other-app"}),
            "The provider's answer was made for another app.",
        ),
        (
            json!({"iss": "https://auth.example.test"}),
            "The answer comes from another provider than the one in the settings.",
        ),
        (
            json!({"exp": 1_700_000_000}),
            "The provider's answer has expired, or the clocks of the Hub and the provider differ.",
        ),
    ] {
        let mut claims = claims;
        claims["sub"] = json!("1");
        let (status, refusal) = sso(&hub, &provider, claims).await;
        assert_eq!(
            (status, &refusal["error"]),
            (StatusCode::FORBIDDEN, &json!(sentence))
        );
        let (_, outcome, detail) = audit(&hub, "auth.login").await.remove(0);
        assert_eq!(outcome, "denied");
        assert!(detail.ends_with(sentence), "{detail}");
    }
    provider.forge(true);
    let (status, refusal) = sso(&hub, &provider, json!({"sub": "1"})).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(
        refusal["error"],
        "The signature on the provider's answer is wrong."
    );
    provider.forge(false);

    // Somebody who caught the code and the state has no proof for them.
    let (page, state) = begin(&hub).await;
    let code = provider.approve(&page, json!({"sub": "1"}));
    let body = json!({"code": code, "state": state, "redirect_uri": DESKTOP_REDIRECT_URI,
        "code_verifier": "another-proof-that-is-long-enough-0123456789"});
    assert_eq!(
        post(&hub, "", FINISH, body).await.0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(finish(&hub, &code, &state).await.0, StatusCode::BAD_REQUEST);

    let (page, state) = begin(&hub).await;
    let code = provider.approve(&page, json!({"sub": "1"}));
    assert_eq!(finish(&hub, &code, &state).await.0, StatusCode::OK);
    let (status, refusal) = finish(&hub, &code, &state).await;
    assert_eq!(
        (status, &refusal["code"]),
        (StatusCode::BAD_REQUEST, &json!("start_again"))
    );

    // The provider may change its keys at any time.
    provider.change_key("key-2");
    assert_eq!(
        sso(&hub, &provider, json!({"sub": "1"})).await.0,
        StatusCode::OK
    );

    let body = json!({"redirect_uri": "http://127.0.0.1:50000/oauth2redirect",
        "code_challenge": challenge_of(VERIFIER), "code_challenge_method": "S256"});
    assert_eq!(post(&hub, "", START, body).await.0, StatusCode::BAD_REQUEST);
}

/// Risk: a test says that wrong settings work, the client secret goes to another provider or
/// to somebody without the right, or the owner is locked out while the provider is down.
#[tokio::test]
async fn settings_are_checked_and_passwords_work_without_the_provider() {
    let provider = FakeProvider::start().await;
    let hub = start(&provider).await;
    let test = |changes: Value| {
        let mut settings = provider.settings();
        for (name, value) in changes.as_object().expect("object") {
            settings[name] = value.clone();
        }
        let hub = &hub;
        async move { post(hub, HUB_TOKEN, &format!("{SETTINGS}/test"), settings).await }
    };
    assert_eq!(test(json!({})).await.1, json!({"ok": true, "error": null}));
    // The saved secret counts when none was typed.
    assert_eq!(test(json!({"client_secret": null})).await.1["ok"], true);
    for (change, error) in [
        (
            json!({"client_secret": "wrong"}),
            "The provider refused the client ID or the client secret.",
        ),
        (
            json!({"ca_cert_pem": null}),
            "The certificate of 127.0.0.1 is not trusted. Add its CA certificate.",
        ),
        (
            json!({"issuer_url": provider.issuer.trim_end_matches('/')}),
            &*format!(
                "The provider calls itself {}. Enter exactly that as the issuer.",
                provider.issuer
            ),
        ),
        (
            json!({"issuer_url": "https://169.254.169.254"}),
            "The address 169.254.169.254 cannot be used for a provider.",
        ),
    ] {
        let (_, answer) = test(change).await;
        assert_eq!(answer, json!({"ok": false, "error": error}));
    }
    let borrowed = json!({"client_secret": null, "issuer_url": "https://auth.example.test"});
    assert_eq!(test(borrowed.clone()).await.0, StatusCode::BAD_REQUEST);
    let mut settings = provider.settings();
    settings["client_secret"] = Value::Null;
    settings["issuer_url"] = borrowed["issuer_url"].clone();
    let (status, _) = call(&hub, HUB_TOKEN, Method::PUT, SETTINGS, Some(settings)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let (_, viewer) = sso(&hub, &provider, json!({"sub": "1"})).await;
    let viewer = viewer["token"].as_str().expect("token");
    assert_eq!(
        call(&hub, viewer, Method::GET, SETTINGS, None).await.0,
        StatusCode::FORBIDDEN
    );
    let (_, ways) = call(&hub, "", Method::GET, "/api/v2/auth/providers", None).await;
    assert_eq!(
        ways["oidc"],
        json!({"enabled": true, "display_name": "Single sign-on"})
    );

    let settings = provider.settings();
    provider.go_down().await;
    // Saving forgets what the Hub read from the provider.
    save(&hub, settings).await;
    let body = json!({"redirect_uri": DESKTOP_REDIRECT_URI,
        "code_challenge": challenge_of(VERIFIER), "code_challenge_method": "S256"});
    let (status, refusal) = post(&hub, "", START, body).await;
    assert_eq!(status, StatusCode::BAD_GATEWAY);
    let sentence = "The sign-in provider at 127.0.0.1 does not answer.";
    assert_eq!(refusal["error"], sentence);
    sign_in(&hub, "demo").await;
}
