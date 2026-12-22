//! Two-factor sign-in and single sign-on after a Hub restart on PostgreSQL.

use std::sync::Arc;

use http::{Method, StatusCode};
use labtether_client_core::sso::{DESKTOP_REDIRECT_URI, challenge_of};
use labtether_hub_db::PostgresStore;
use labtether_hub_db::pg_sign_in::{SSO_SCOPE, SSO_SECRET, TWO_FACTOR_SCOPE};
use labtether_hub_db::pg_test_db::TestPgDb;
use labtether_hub_server::data_key::DataKey;
use labtether_hub_server::{AppState, PgHubRepos, TestHub};
use serde_json::json;

use crate::fake_provider::{CLIENT_SECRET, FakeProvider};
use crate::http_calls::call;
use crate::people::{HUB_TOKEN, app_code, create_owner, post, sign_in, sign_in_with_code, turn_on};

const VERIFIER: &str = "a-proof-that-only-this-test-knows-0123456789";

async fn start(pg: &Arc<PostgresStore>, data_key: u8) -> TestHub {
    let state = AppState::with_postgres(Arc::clone(pg), HUB_TOKEN, "shared", false, false);
    let data_key = data_encoding::BASE64.encode(&[data_key; 32]);
    state.key().set(DataKey::parse(&data_key));
    state.hydrate_from_postgres().await.expect("load");
    TestHub::start_with_state(state).await
}

/// Returns the user id and role after a sign-in with the provider.
async fn sso(hub: &TestHub, provider: &FakeProvider) -> (String, String) {
    let body = json!({"redirect_uri": DESKTOP_REDIRECT_URI,
        "code_challenge": challenge_of(VERIFIER), "code_challenge_method": "S256"});
    let (_, started) = post(hub, "", "/api/v2/auth/oidc/start", body).await;
    let page = started["auth_url"].as_str().expect("page");
    let claims = json!({"sub": "1", "name": "Anna", "groups": ["homelab-ops"]});
    let body = json!({"code": provider.approve(page, claims), "state": started["state"],
        "redirect_uri": DESKTOP_REDIRECT_URI, "code_verifier": VERIFIER});
    let (status, answer) = post(hub, "", "/api/v2/auth/oidc/callback", body).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let text = |name: &str| answer[name].as_str().expect("text").to_owned();
    (text("user_id"), text("role"))
}

/// Risk: a restart turns two-factor sign-in off, lets a used code work again, gives a person
/// at the provider a second account, or a secret is readable in the database.
#[tokio::test]
async fn sign_in_settings_and_used_codes_survive_a_restart() {
    let Some(db) = TestPgDb::from_env("pg19_sign_in").await.expect("test db") else {
        eprintln!("skipping: LABTETHER_TEST_DATABASE_URL is not set");
        return;
    };
    let pg = Arc::new(db.store().clone());
    let provider = FakeProvider::start().await;
    let hub = start(&pg, 7).await;
    create_owner(&hub, "demo").await;
    let session = sign_in(&hub, "demo").await;
    let (key, recovery) = turn_on(&hub, &session).await;
    let code = app_code(&key, 0);
    assert_eq!(
        sign_in_with_code(&hub, "demo", &code).await.0,
        StatusCode::OK
    );
    assert_eq!(
        sign_in_with_code(&hub, "demo", &recovery[0]).await.0,
        StatusCode::OK
    );
    let settings = Some(provider.settings());
    let path = "/api/v2/settings/oidc";
    let (status, _) = call(&hub, HUB_TOKEN, Method::PUT, path, settings).await;
    assert_eq!(status, StatusCode::OK);
    let anna = sso(&hub, &provider).await;
    assert_eq!(anna.1, "operator");
    drop(hub);

    let repos = PgHubRepos::from_store(&pg);
    let users = repos.auth.list_two_factor().await.expect("rows");
    let sealed = repos
        .secrets
        .get_secret(TWO_FACTOR_SCOPE, &users[0].user_id)
        .await;
    let mut stored = sealed.expect("query").expect("key").ciphertext;
    let sealed = repos.secrets.get_secret(SSO_SCOPE, SSO_SECRET).await;
    stored.extend(sealed.expect("query").expect("secret").ciphertext);
    stored.extend(format!("{users:?}").into_bytes());
    for secret in [
        key.as_str(),
        CLIENT_SECRET,
        &recovery[1],
        &recovery[1].replace('-', ""),
    ] {
        let found = stored
            .windows(secret.len())
            .any(|part| part == secret.as_bytes());
        assert!(!found, "stored readable");
    }

    let hub = start(&pg, 7).await;
    for used in [&code, &recovery[0]] {
        assert_eq!(
            sign_in_with_code(&hub, "demo", used).await.0,
            StatusCode::FORBIDDEN
        );
    }
    let next = app_code(&key, 1);
    assert_eq!(
        sign_in_with_code(&hub, "demo", &next).await.0,
        StatusCode::OK
    );
    assert_eq!(sso(&hub, &provider).await, anna);
    drop(hub);

    // With another key the codes of the app cannot be checked, and recovery codes still can.
    let hub = start(&pg, 8).await;
    let (status, refusal) = sign_in_with_code(&hub, "demo", &app_code(&key, 1)).await;
    assert_eq!(status, StatusCode::CONFLICT);
    let error = refusal["error"].as_str().expect("sentence");
    assert!(error.ends_with("Use a recovery code."), "{error}");
    assert_eq!(
        sign_in_with_code(&hub, "demo", &recovery[1]).await.0,
        StatusCode::OK
    );
    let (_, saved) = call(&hub, HUB_TOKEN, Method::GET, path, None).await;
    let problem = saved["problem"].as_str().expect("problem");
    assert!(
        problem.starts_with("The Hub cannot read the client secret"),
        "{problem}"
    );
    db.cleanup().await;
}
