//! A small OpenID provider on a loopback port. It signs what a test tells it to sign.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};

use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair};
use axum::body::{Bytes, to_bytes};
use axum::extract::{Request, State};
use axum::http::{StatusCode, header};
use axum::routing::{get, post};
use axum::{Json, Router};
use data_encoding::{BASE64, BASE64URL_NOPAD};
use labtether_client_core::sso::challenge_of;
use labtether_hub_db::unix_now;
use labtether_hub_server::serve_pq_tls;
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use url::Url;

use crate::pki::shared_test_pki;

pub const CLIENT_ID: &str = "labtether";
pub const CLIENT_SECRET: &str = "provider secret/1";

struct Grant {
    asked: HashMap<String, String>,
    claims: Value,
}

struct Inner {
    issuer: String,
    key: EcdsaKeyPair,
    key_id: String,
    /// Signs with a key it does not publish.
    forging: bool,
    grants: HashMap<String, Grant>,
}

type Shared = Arc<Mutex<Inner>>;

pub struct FakeProvider {
    pub issuer: String,
    inner: Shared,
    server: JoinHandle<()>,
}

fn new_key() -> EcdsaKeyPair {
    EcdsaKeyPair::generate(&ECDSA_P256_SHA256_FIXED_SIGNING).expect("key")
}

fn locked(inner: &Shared) -> MutexGuard<'_, Inner> {
    inner.lock().expect("provider")
}

impl FakeProvider {
    pub async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let address = listener.local_addr().expect("address");
        let issuer = format!("https://127.0.0.1:{}/app/", address.port());
        let inner = Arc::new(Mutex::new(Inner {
            issuer: issuer.clone(),
            key: new_key(),
            key_id: "key-1".to_owned(),
            forging: false,
            grants: HashMap::new(),
        }));
        let app = Router::new()
            .route("/app/.well-known/openid-configuration", get(describe))
            .route("/app/keys", get(keys))
            .route("/app/token", post(token))
            .with_state(Arc::clone(&inner));
        let pki = shared_test_pki();
        let (certs, key) = (pki.server_certs(), pki.server_key());
        let server = tokio::spawn(async move {
            let forever = std::future::pending();
            let _ = serve_pq_tls(listener, app, certs, key, false, forever).await;
        });
        Self {
            issuer,
            inner,
            server,
        }
    }

    /// Settings for the Hub.
    pub fn settings(&self) -> Value {
        let ca = std::str::from_utf8(shared_test_pki().ca_pem()).expect("PEM");
        json!({"enabled": true, "issuer_url": self.issuer, "client_id": CLIENT_ID,
            "client_secret": CLIENT_SECRET, "ca_cert_pem": ca, "auto_provision": true,
            "admin_role_values": ["homelab-admins"], "operator_role_values": ["homelab-ops"]})
    }

    /// Does what the browser and the person do on the sign-in page. `claims` replace what the
    /// ID token would say. Returns the code.
    pub fn approve(&self, page: &str, claims: Value) -> String {
        let page = Url::parse(page).expect("sign-in page");
        let asked: HashMap<String, String> = page.query_pairs().into_owned().collect();
        assert_eq!(asked["response_type"], "code");
        assert_eq!(asked["client_id"], CLIENT_ID);
        assert_eq!(asked["code_challenge_method"], "S256");
        let mut inner = locked(&self.inner);
        let code = format!("code-{}", inner.grants.len());
        inner.grants.insert(code.clone(), Grant { asked, claims });
        code
    }

    pub fn change_key(&self, name: &str) {
        let mut inner = locked(&self.inner);
        inner.key = new_key();
        inner.key_id = name.to_owned();
    }

    pub fn forge(&self, forging: bool) {
        locked(&self.inner).forging = forging;
    }

    pub async fn go_down(self) {
        self.server.abort();
        let _ = self.server.await;
    }
}

async fn describe(State(inner): State<Shared>) -> Json<Value> {
    let issuer = &locked(&inner).issuer;
    Json(
        json!({"issuer": issuer, "authorization_endpoint": format!("{issuer}authorize?flow=1"),
        "token_endpoint": format!("{issuer}token"), "jwks_uri": format!("{issuer}keys")}),
    )
}

async fn keys(State(inner): State<Shared>) -> Json<Value> {
    let inner = locked(&inner);
    let point = inner.key.public_key().as_ref();
    let part = |range: std::ops::Range<usize>| BASE64URL_NOPAD.encode(&point[range]);
    Json(
        json!({"keys": [{"kty": "EC", "crv": "P-256", "alg": "ES256", "use": "sig",
        "kid": inner.key_id, "x": part(1..33), "y": part(33..65)}]}),
    )
}

async fn token(State(inner): State<Shared>, request: Request) -> (StatusCode, Json<Value>) {
    let refuse = |code, error: &str| (code, Json(json!({"error": error})));
    let (parts, body) = request.into_parts();
    let body: Bytes = to_bytes(body, 65_536).await.expect("body");
    let form: HashMap<String, String> = url::form_urlencoded::parse(&body).into_owned().collect();
    let expected = BASE64.encode(format!("{CLIENT_ID}:provider+secret%2F1").as_bytes());
    let given = parts.headers.get(header::AUTHORIZATION);
    if given.and_then(|value| value.to_str().ok()) != Some(&format!("Basic {expected}")) {
        return refuse(StatusCode::UNAUTHORIZED, "invalid_client");
    }
    let mut inner = locked(&inner);
    let Some(grant) = inner.grants.remove(&form["code"]) else {
        return refuse(StatusCode::BAD_REQUEST, "invalid_grant");
    };
    if form["redirect_uri"] != grant.asked["redirect_uri"]
        || challenge_of(&form["code_verifier"]) != grant.asked["code_challenge"]
    {
        return refuse(StatusCode::BAD_REQUEST, "invalid_grant");
    }
    let mut claims = json!({"iss": inner.issuer, "aud": CLIENT_ID, "nonce": grant.asked["nonce"],
        "iat": unix_now(), "exp": unix_now() + 300});
    for (name, value) in grant.claims.as_object().expect("claims") {
        claims[name] = value.clone();
    }
    let part = |value: Value| BASE64URL_NOPAD.encode(value.to_string().as_bytes());
    let head = json!({"alg": "ES256", "kid": inner.key_id});
    let signed = format!("{}.{}", part(head), part(claims));
    let other = new_key();
    let key = if inner.forging { &other } else { &inner.key };
    let signature = key.sign(&SystemRandom::new(), signed.as_bytes());
    let signature = BASE64URL_NOPAD.encode(signature.expect("sign").as_ref());
    let answer = json!({"access_token": "unused", "token_type": "Bearer",
        "id_token": format!("{signed}.{signature}")});
    (StatusCode::OK, Json(answer))
}
