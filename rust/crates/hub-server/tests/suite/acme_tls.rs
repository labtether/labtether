//! End-to-end integration test for pure-Rust RFC 8555 ACME v2 automatic TLS and live
//! post-quantum TLS 1.3 certificate hot-reload.

use std::fs;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::{Path, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, head, post};
use axum::{Json, Router};
use data_encoding::BASE64URL_NOPAD;
use http::Request;
use http_body_util::BodyExt;
use hyper::body::Bytes;
use labtether_hub_db::MemoryStore;
use labtether_hub_server::acme::{AcmeConfig, issue_once, start_acme};
use labtether_hub_server::http_util::build_pq_https_client;
use labtether_hub_server::{AppState, router, serve_pq_tls_with_resolver};
use labtether_pq_crypto::{
    is_post_quantum_kx, load_pem_certs, load_pem_private_key, pq_client_config,
    root_cert_store_from_pem,
};
use rcgen::{
    BasicConstraints, CertificateParams, CertificateSigningRequestParams, CertifiedIssuer, IsCa,
    KeyPair, PKCS_ECDSA_P256_SHA256,
};
use rustls_pki_types::{CertificateSigningRequestDer, ServerName};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tokio_rustls::TlsConnector;

use crate::fake_docker::{acceptor, serve};
use crate::pki::shared_test_pki;

static DIR_SEQ: AtomicU64 = AtomicU64::new(0);

fn temp_cache_dir(label: &str) -> PathBuf {
    let seq = DIR_SEQ.fetch_add(1, Ordering::Relaxed);
    let dir =
        std::env::temp_dir().join(format!("lt-acme-e2e-{label}-{}-{seq}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir");
    dir
}

struct MockAcmeState {
    base_url: String,
    http01_port: u16,
    ca: CertifiedIssuer<'static, KeyPair>,
    ca_pem: String,
    account_calls: AtomicUsize,
    order_seq: AtomicUsize,
    injected_bad_nonce: AtomicBool,
    challenge_token: String,
    authz_valid: AtomicBool,
    issued_chains: Mutex<Vec<String>>,
}

struct MockAcmeServer {
    state: Arc<MockAcmeState>,
    task: JoinHandle<()>,
}

impl MockAcmeServer {
    async fn start(http01_port: u16) -> Self {
        let mut ca_params = CertificateParams::new(Vec::<String>::new()).expect("ca params");
        ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        let ca_key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256).expect("ca key");
        let ca = CertifiedIssuer::self_signed(ca_params, ca_key).expect("ca issuer");
        let ca_pem = ca.pem();

        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr: SocketAddr = listener.local_addr().expect("addr");
        let base_url = format!("https://{addr}");

        let state = Arc::new(MockAcmeState {
            base_url,
            http01_port,
            ca,
            ca_pem,
            account_calls: AtomicUsize::new(0),
            order_seq: AtomicUsize::new(0),
            injected_bad_nonce: AtomicBool::new(false),
            challenge_token: "test-http01-token-abc123".to_owned(),
            authz_valid: AtomicBool::new(false),
            issued_chains: Mutex::new(Vec::new()),
        });

        let app = Router::new()
            .route("/directory", get(acme_directory))
            .route("/new-nonce", head(acme_new_nonce))
            .route("/new-acct", post(acme_new_account))
            .route("/new-order", post(acme_new_order))
            .route("/authz/{id}", post(acme_authz))
            .route("/challenge/{id}", post(acme_trigger_challenge))
            .route("/finalize/{id}", post(acme_finalize))
            .route("/order/{id}", post(acme_order_status))
            .route("/cert/{id}", post(acme_download_cert))
            .with_state(Arc::clone(&state));
        let task = tokio::spawn(serve(listener, app, Some(acceptor(false))));
        Self { state, task }
    }

    fn directory_url(&self) -> String {
        format!("{}/directory", self.state.base_url)
    }

    fn issued_ca_pem(&self) -> &str {
        &self.state.ca_pem
    }
}

impl Drop for MockAcmeServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn with_nonce(mut resp: Response) -> Response {
    resp.headers_mut()
        .insert("replay-nonce", HeaderValue::from_static("nonce-fresh-1"));
    resp
}

async fn acme_directory(State(state): State<Arc<MockAcmeState>>) -> Response {
    with_nonce(
        Json(json!({
            "newNonce": format!("{}/new-nonce", state.base_url),
            "newAccount": format!("{}/new-acct", state.base_url),
            "newOrder": format!("{}/new-order", state.base_url),
        }))
        .into_response(),
    )
}

async fn acme_new_nonce() -> Response {
    with_nonce(StatusCode::OK.into_response())
}

async fn acme_new_account(
    State(state): State<Arc<MockAcmeState>>,
    Json(jws): Json<Value>,
) -> Response {
    let protected = decode_b64_json(jws["protected"].as_str().expect("protected"));
    assert_eq!(protected["alg"], "ES256");
    assert!(protected.get("jwk").is_some(), "newAccount must send jwk");
    state.account_calls.fetch_add(1, Ordering::SeqCst);
    let mut resp = (StatusCode::CREATED, Json(json!({ "status": "valid" }))).into_response();
    resp.headers_mut().insert(
        header::LOCATION,
        HeaderValue::from_str(&format!("{}/acct/1", state.base_url)).expect("loc"),
    );
    with_nonce(resp)
}

async fn acme_new_order(
    State(state): State<Arc<MockAcmeState>>,
    Json(jws): Json<Value>,
) -> Response {
    let protected = decode_b64_json(jws["protected"].as_str().expect("protected"));
    if protected["kid"] != format!("{}/acct/1", state.base_url) {
        return with_nonce(
            (
                StatusCode::BAD_REQUEST,
                Json(json!({
                    "type": "urn:ietf:params:acme:error:accountDoesNotExist",
                    "detail": "Account not found"
                })),
            )
                .into_response(),
        );
    }
    // Force a single RFC 8555 §6.5 badNonce error to prove the client retries cleanly.
    if !state.injected_bad_nonce.swap(true, Ordering::SeqCst) {
        return with_nonce(
            (
                StatusCode::BAD_REQUEST,
                Json(json!({
                    "type": "urn:ietf:params:acme:error:badNonce",
                    "detail": "stale nonce"
                })),
            )
                .into_response(),
        );
    }
    let id = state.order_seq.fetch_add(1, Ordering::SeqCst);
    state.authz_valid.store(false, Ordering::SeqCst);
    let mut resp = (
        StatusCode::CREATED,
        Json(json!({
            "status": "pending",
            "authorizations": [format!("{}/authz/{id}", state.base_url)],
            "finalize": format!("{}/finalize/{id}", state.base_url),
        })),
    )
        .into_response();
    resp.headers_mut().insert(
        header::LOCATION,
        HeaderValue::from_str(&format!("{}/order/{id}", state.base_url)).expect("loc"),
    );
    with_nonce(resp)
}

async fn acme_authz(State(state): State<Arc<MockAcmeState>>, Path(id): Path<usize>) -> Response {
    let status = if state.authz_valid.load(Ordering::SeqCst) {
        "valid"
    } else {
        "pending"
    };
    with_nonce(
        Json(json!({
            "status": status,
            // Risk: one type that the Hub does not know, here without a token,
            // makes the whole answer unreadable and no certificate ever comes.
            "challenges": [{
                "type": "dns-persist-01",
                "url": format!("{}/challenge/other", state.base_url),
                "issuer-domain-names": ["ca.example.test"],
                "status": status,
            }, {
                "type": "http-01",
                "url": format!("{}/challenge/{id}", state.base_url),
                "token": state.challenge_token,
                "status": status,
            }]
        }))
        .into_response(),
    )
}

async fn acme_trigger_challenge(State(state): State<Arc<MockAcmeState>>) -> Response {
    // Verify the Hub's live HTTP-01 challenge server over real TCP!
    let client = build_pq_https_client(false, true, None).expect("http client");
    let uri = format!(
        "http://127.0.0.1:{}/.well-known/acme-challenge/{}",
        state.http01_port, state.challenge_token
    );
    let req = Request::builder()
        .uri(&uri)
        .body(http_body_util::Full::new(Bytes::new()))
        .expect("req");
    let resp = client.request(req).await.expect("http-01 request");
    assert_eq!(resp.status(), StatusCode::OK, "HTTP-01 must serve 200");
    let bytes = resp.into_body().collect().await.expect("body").to_bytes();
    let text = String::from_utf8(bytes.to_vec()).expect("utf8");
    assert!(
        text.starts_with(&format!("{}.", state.challenge_token)),
        "expected '<token>.<thumbprint>', got '{text}'"
    );
    state.authz_valid.store(true, Ordering::SeqCst);
    let mut answer = Json(json!({ "status": "valid" })).into_response();
    answer
        .headers_mut()
        .insert(header::RETRY_AFTER, HeaderValue::from_static("0"));
    with_nonce(answer)
}

async fn acme_finalize(
    State(state): State<Arc<MockAcmeState>>,
    Path(id): Path<usize>,
    Json(jws): Json<Value>,
) -> Response {
    let payload = decode_b64_json(jws["payload"].as_str().expect("payload"));
    let csr_der = BASE64URL_NOPAD
        .decode(payload["csr"].as_str().expect("csr").as_bytes())
        .expect("csr b64");
    let csr_der = CertificateSigningRequestDer::from(csr_der);
    let csr = CertificateSigningRequestParams::from_der(&csr_der).expect("parse csr");
    let leaf = csr.signed_by(&state.ca).expect("sign csr");
    let fullchain = format!("{}\n{}", leaf.pem(), state.ca_pem);
    state.issued_chains.lock().expect("chains").push(fullchain);
    with_nonce(
        Json(json!({
            "status": "valid",
            "finalize": format!("{}/finalize/{id}", state.base_url),
            "certificate": format!("{}/cert/{id}", state.base_url),
        }))
        .into_response(),
    )
}

async fn acme_order_status(
    State(state): State<Arc<MockAcmeState>>,
    Path(id): Path<usize>,
) -> Response {
    with_nonce(
        Json(json!({
            "status": "valid",
            "finalize": format!("{}/finalize/{id}", state.base_url),
            "certificate": format!("{}/cert/{id}", state.base_url),
        }))
        .into_response(),
    )
}

async fn acme_download_cert(
    State(state): State<Arc<MockAcmeState>>,
    Path(id): Path<usize>,
) -> Response {
    let chains = state.issued_chains.lock().expect("chains");
    let pem = chains.get(id).expect("issued chain").clone();
    with_nonce(
        (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "application/pem-certificate-chain")],
            pem,
        )
            .into_response(),
    )
}

fn decode_b64_json(raw: &str) -> Value {
    let bytes = BASE64URL_NOPAD.decode(raw.as_bytes()).expect("b64url");
    serde_json::from_slice(&bytes).expect("json")
}

async fn probe_pq_https(addr: SocketAddr, sni: &str, ca_pem: &[u8]) -> Result<String, String> {
    let roots = root_cert_store_from_pem(ca_pem).map_err(|e| e.to_string())?;
    let cfg = pq_client_config(roots, true).map_err(|e| e.to_string())?;
    let connector = TlsConnector::from(Arc::new(cfg));
    let tcp = TcpStream::connect(addr).await.map_err(|e| e.to_string())?;
    let server_name = ServerName::try_from(sni.to_owned()).map_err(|e| e.to_string())?;
    let mut tls = connector
        .connect(server_name, tcp)
        .await
        .map_err(|e| e.to_string())?;
    let kx = tls
        .get_ref()
        .1
        .negotiated_key_exchange_group()
        .ok_or_else(|| "missing kx group".to_owned())?;
    assert!(
        is_post_quantum_kx(kx.name()),
        "expected PQ key exchange, got {:?}",
        kx.name()
    );
    let req = format!("GET /healthz HTTP/1.1\r\nHost: {sni}\r\nConnection: close\r\n\r\n");
    tls.write_all(req.as_bytes())
        .await
        .map_err(|e| e.to_string())?;
    let mut buf = Vec::new();
    tls.read_to_end(&mut buf).await.map_err(|e| e.to_string())?;
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

/// Risk: ACME issuance fails on badNonce retry, leaves HTTP-01 tokens stuck, fails to swap certs
/// live under strict PQ TLS 1.3, or breaks loopback Docker health checks.
#[tokio::test]
async fn acme_issues_persists_and_hot_reloads_pq_tls_cert_while_preserving_loopback_healthcheck() {
    // Reserve an ephemeral port for the Hub's HTTP-01 listener.
    let probe_listener = TcpListener::bind("127.0.0.1:0").await.expect("probe bind");
    let http01_addr = probe_listener.local_addr().expect("addr");
    drop(probe_listener);

    let mock_acme = MockAcmeServer::start(http01_addr.port()).await;
    let cache_dir = temp_cache_dir("live-swap");
    let acme_ca_pem = std::str::from_utf8(shared_test_pki().ca_pem())
        .expect("utf8")
        .to_owned();
    let cfg = AcmeConfig {
        domains: vec!["hub.example.test".to_owned()],
        email: Some("ops@example.test".to_owned()),
        directory_url: mock_acme.directory_url(),
        http_bind: http01_addr,
        cache_dir: cache_dir.clone(),
        strict_pq: true,
        allow_insecure_http: false,
        ca_pem: Some(acme_ca_pem),
    };

    let fallback_certs = shared_test_pki().server_certs();
    let fallback_key = shared_test_pki().server_key();
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let (acme_handle, acme_tasks) = start_acme(
        cfg.clone(),
        fallback_certs,
        fallback_key,
        shutdown_rx.clone(),
    )
    .await
    .expect("start_acme");

    let app_state = AppState::with_store_and_tls(
        Arc::new(MemoryStore::new()),
        "hub-token",
        "agent-token",
        true,
        true,
    );
    let https_listener = TcpListener::bind("127.0.0.1:0").await.expect("https bind");
    let https_addr = https_listener.local_addr().expect("https addr");
    let mut https_shutdown = shutdown_rx.clone();
    let https_task = tokio::spawn(serve_pq_tls_with_resolver(
        https_listener,
        router(app_state),
        acme_handle.resolver(),
        true,
        async move {
            let _ = https_shutdown.changed().await;
        },
    ));

    // Wait for background cold-boot ACME issuance to finish and swap in the new cert.
    let mut ready = false;
    for _ in 0..80 {
        if acme_handle.resolver().has_acme_cert() {
            ready = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(ready, "background ACME issuance did not activate cert");

    // 1. Public domain SNI receives the ACME-issued cert over strict PQ TLS 1.3!
    let public_resp = probe_pq_https(
        https_addr,
        "hub.example.test",
        mock_acme.issued_ca_pem().as_bytes(),
    )
    .await
    .expect("ACME cert should validate against mock ACME CA");
    assert!(
        public_resp.starts_with("HTTP/1.1 200 OK") && public_resp.contains("\"ok\""),
        "{public_resp}"
    );

    // 2. Loopback IP (Docker healthcheck) STILL receives the local fallback cert!
    let local_resp = probe_pq_https(https_addr, "127.0.0.1", shared_test_pki().ca_pem())
        .await
        .expect("loopback fallback cert should keep working for healthcheck");
    assert!(
        local_resp.starts_with("HTTP/1.1 200 OK") && local_resp.contains("\"ok\""),
        "{local_resp}"
    );

    // 3. Challenge token was cleaned up immediately after HTTP-01 validation.
    assert!(
        acme_handle
            .challenges()
            .get(&mock_acme.state.challenge_token)
            .is_none()
    );

    // 4. Persisted PEM files and account metadata exist on disk.
    let saved_chain = fs::read(cache_dir.join("fullchain.pem")).expect("fullchain.pem");
    let saved_key = fs::read(cache_dir.join("privkey.pem")).expect("privkey.pem");
    assert!(!load_pem_certs(&saved_chain).expect("certs").is_empty());
    assert!(load_pem_private_key(&saved_key).is_ok());
    assert!(cache_dir.join("account.key").is_file());
    assert!(cache_dir.join("account.json").is_file());

    // 5. Re-running issuance reuses the saved account kid (no second newAccount call) and swaps cert.
    issue_once(&cfg, acme_handle.challenges(), &acme_handle.resolver())
        .await
        .expect("renewal pass");
    assert_eq!(mock_acme.state.account_calls.load(Ordering::SeqCst), 1);
    assert_eq!(mock_acme.state.order_seq.load(Ordering::SeqCst), 2);

    // 6. Risk: the server lost the saved account, and no renewal ever works again.
    let gone = json!({
        "directory_url": cfg.directory_url,
        "kid": format!("{}/acct/gone", mock_acme.state.base_url),
    });
    fs::write(cache_dir.join("account.json"), gone.to_string()).expect("account.json");
    issue_once(&cfg, acme_handle.challenges(), &acme_handle.resolver())
        .await
        .expect("renewal with a new account");
    assert_eq!(mock_acme.state.account_calls.load(Ordering::SeqCst), 2);

    let _ = shutdown_tx.send(true);
    let _ = https_task.await;
    for t in acme_tasks {
        let _ = t.await;
    }
    let _ = fs::remove_dir_all(&cache_dir);
}
