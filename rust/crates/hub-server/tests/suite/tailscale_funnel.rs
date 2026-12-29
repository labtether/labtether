//! End-to-end tests for pure-Rust Tailscale LocalAPI, Serve/Funnel routing, and PQ TLS cert hot-reload.

use std::sync::{Arc, Mutex};

use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::routing::get;
use axum::{Json, Router};
use http::Method;
use labtether_client_core::tailscale::{TailscaleServeMode, TailscaleServeUpdate};
use labtether_hub_server::TestHub;
use labtether_hub_server::tailscale::{ServeConfig, TailscaleConfig, start_tailscale_tls};
use serde_json::{Value, json};
#[cfg(not(unix))]
use tokio::net::TcpListener;
use tokio::sync::watch;

use crate::access_removal::{HUB_TOKEN, operator};
use crate::http_calls::call;
use crate::pki::shared_test_pki;

#[derive(Clone)]
struct MockLocalApiState {
    backend_state: Arc<Mutex<String>>,
    funnel_enabled: Arc<Mutex<bool>>,
    serve_config: Arc<Mutex<ServeConfig>>,
    cert_pem: Vec<u8>,
    key_pem: Vec<u8>,
}

async fn start_mock_localapi(
    funnel_enabled: bool,
    initial_serve: ServeConfig,
) -> (String, MockLocalApiState, tokio::task::JoinHandle<()>) {
    let pki = shared_test_pki();
    let ts_cert = rcgen::generate_simple_self_signed(vec!["hub01.taildemo.ts.net".to_owned()])
        .expect("generate ts.net cert");
    let state = MockLocalApiState {
        backend_state: Arc::new(Mutex::new("Running".to_owned())),
        funnel_enabled: Arc::new(Mutex::new(funnel_enabled)),
        serve_config: Arc::new(Mutex::new(initial_serve)),
        cert_pem: ts_cert.cert.pem().into_bytes(),
        key_pem: ts_cert.signing_key.serialize_pem().into_bytes(),
    };
    let _ = pki;

    let app = Router::new()
        .route("/localapi/v0/status", get(mock_status))
        .route(
            "/localapi/v0/serve-config",
            get(mock_get_serve).post(mock_post_serve),
        )
        .route("/localapi/v0/cert/{domain}", get(mock_cert))
        .with_state(state.clone());

    #[cfg(unix)]
    {
        let base = std::env::temp_dir();
        let dir = if base.as_os_str().len() > 64 {
            std::path::PathBuf::from("/tmp")
        } else {
            base
        };
        let sock_path = dir.join(format!("lt-ts-{}-{}.sock", std::process::id(), rand_id()));
        let _ = std::fs::remove_file(&sock_path);
        let listener = tokio::net::UnixListener::bind(&sock_path).expect("bind unix socket");
        let handle = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        (sock_path.display().to_string(), state, handle)
    }
    #[cfg(not(unix))]
    {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind tcp");
        let addr = listener.local_addr().unwrap();
        let handle = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        (format!("http://{addr}"), state, handle)
    }
}

#[cfg(unix)]
fn rand_id() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(1);
    SEQ.fetch_add(1, Ordering::Relaxed)
}

fn check_localapi_headers(headers: &HeaderMap) -> Result<(), StatusCode> {
    let host = headers
        .get("host")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let sec = headers
        .get("sec-tailscale")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if host != "local-tailscaled.sock" || sec != "localapi" {
        return Err(StatusCode::FORBIDDEN);
    }
    Ok(())
}

async fn mock_status(
    State(state): State<MockLocalApiState>,
    headers: HeaderMap,
) -> Result<Json<Value>, StatusCode> {
    check_localapi_headers(&headers)?;
    let backend = state.backend_state.lock().unwrap().clone();
    let funnel = *state.funnel_enabled.lock().unwrap();
    let mut caps = vec!["https".to_owned()];
    if funnel {
        caps.push("https://tailscale.com/cap/funnel-ports".to_owned());
    }
    Ok(Json(json!({
        "BackendState": backend,
        "CertDomains": ["hub01.taildemo.ts.net"],
        "Self": {
            "DNSName": "hub01.taildemo.ts.net.",
            "TailscaleIPs": ["100.64.0.10"],
            "Capabilities": caps,
        }
    })))
}

async fn mock_get_serve(
    State(state): State<MockLocalApiState>,
    headers: HeaderMap,
) -> Result<Json<ServeConfig>, StatusCode> {
    check_localapi_headers(&headers)?;
    Ok(Json(state.serve_config.lock().unwrap().clone()))
}

async fn mock_post_serve(
    State(state): State<MockLocalApiState>,
    headers: HeaderMap,
    Json(cfg): Json<ServeConfig>,
) -> Result<StatusCode, StatusCode> {
    check_localapi_headers(&headers)?;
    *state.serve_config.lock().unwrap() = cfg;
    Ok(StatusCode::OK)
}

async fn mock_cert(
    State(state): State<MockLocalApiState>,
    Path(domain): Path<String>,
    uri: Uri,
    headers: HeaderMap,
) -> Result<Vec<u8>, StatusCode> {
    check_localapi_headers(&headers)?;
    if domain != "hub01.taildemo.ts.net" {
        return Err(StatusCode::NOT_FOUND);
    }
    match uri.query().unwrap_or("") {
        "type=crt" => Ok(state.cert_pem.clone()),
        "type=key" => Ok(state.key_pem.clone()),
        _ => Err(StatusCode::BAD_REQUEST),
    }
}

/// Risk: Tailscale Serve/Funnel updates clobber sibling services, allow non-admins, or break
/// end-to-end PQ TLS passthrough and Funnel ACL enforcement.
#[tokio::test]
async fn tailscale_serve_funnel_lifecycle_preserves_siblings_and_enforces_rbac() {
    let mut initial = ServeConfig::default();
    initial.tcp.insert(
        "8443".to_owned(),
        serde_json::from_value(json!({"TCPForward": "127.0.0.1:9999"})).unwrap(),
    );
    let (socket, mock_state, _task) = start_mock_localapi(true, initial).await;
    let hub = TestHub::start(HUB_TOKEN, "agent-token").await;
    hub.state.tailscale().configure(TailscaleConfig {
        socket: socket.clone(),
        target_port: 8443,
        hub_tls_enabled: true,
        tls_passthrough: true,
        cache_dir: None,
        initial_mode: None,
        initial_port: 443,
    });

    // Operator cannot view or change Tailscale settings.
    let (_, op_token) = operator(&hub, "op1").await;
    let (op_get, _) = call(
        &hub,
        &op_token,
        Method::GET,
        "/api/v2/settings/tailscale",
        None,
    )
    .await;
    assert_eq!(op_get, StatusCode::FORBIDDEN);
    let (op_put, _) = call(
        &hub,
        &op_token,
        Method::PUT,
        "/api/v2/settings/tailscale",
        Some(json!({"mode": "serve", "port": 443})),
    )
    .await;
    assert_eq!(op_put, StatusCode::FORBIDDEN);

    // Admin reads initial live status.
    let (st, body) = call(
        &hub,
        HUB_TOKEN,
        Method::GET,
        "/api/v2/settings/tailscale",
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(body["available"], json!(true));
    assert_eq!(body["dns_name"], json!("hub01.taildemo.ts.net"));
    assert_eq!(body["funnel_available"], json!(true));
    assert_eq!(body["serve_mode"], json!("off"));

    // Enable private Serve on 443 (PQ TLS passthrough -> TCPForward, no AllowFunnel).
    let (st, served) = call(
        &hub,
        HUB_TOKEN,
        Method::PUT,
        "/api/v2/settings/tailscale",
        Some(json!({"mode": "serve", "port": 443})),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{served}");
    assert_eq!(served["serve_mode"], json!("serve"));
    assert_eq!(served["url"], json!("https://hub01.taildemo.ts.net"));
    {
        let cfg = mock_state.serve_config.lock().unwrap();
        assert_eq!(cfg.tcp["443"].tcp_forward, "127.0.0.1:8443");
        assert_eq!(cfg.tcp["8443"].tcp_forward, "127.0.0.1:9999");
        assert!(cfg.allow_funnel.is_empty());
    }

    // Upgrade to Funnel on port 10000 -> clears old 443, sets 10000 + AllowFunnel, keeps sibling 8443.
    let (st, funneled) = call(
        &hub,
        HUB_TOKEN,
        Method::PUT,
        "/api/v2/settings/tailscale",
        Some(json!({"mode": "funnel", "port": 10000})),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{funneled}");
    assert_eq!(funneled["serve_mode"], json!("funnel"));
    assert_eq!(
        funneled["url"],
        json!("https://hub01.taildemo.ts.net:10000")
    );
    {
        let cfg = mock_state.serve_config.lock().unwrap();
        assert!(!cfg.tcp.contains_key("443"));
        assert_eq!(cfg.tcp["10000"].tcp_forward, "127.0.0.1:8443");
        assert_eq!(
            cfg.allow_funnel.get("hub01.taildemo.ts.net:10000"),
            Some(&true)
        );
        assert_eq!(cfg.tcp["8443"].tcp_forward, "127.0.0.1:9999");
    }

    // Invalid Funnel port is rejected at field `port`.
    let (bad_st, bad_body) = call(
        &hub,
        HUB_TOKEN,
        Method::PUT,
        "/api/v2/settings/tailscale",
        Some(json!({"mode": "funnel", "port": 8080})),
    )
    .await;
    assert_eq!(bad_st, StatusCode::BAD_REQUEST);
    assert_eq!(bad_body["field"], json!("port"));

    // Turn off -> removes managed port 10000 while sibling 8443 remains intact.
    let (st, off) = call(
        &hub,
        HUB_TOKEN,
        Method::PUT,
        "/api/v2/settings/tailscale",
        Some(json!({"mode": "off", "port": 10000})),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{off}");
    assert_eq!(off["serve_mode"], json!("off"));
    {
        let cfg = mock_state.serve_config.lock().unwrap();
        assert!(!cfg.tcp.contains_key("10000"));
        assert!(cfg.allow_funnel.is_empty());
        assert_eq!(cfg.tcp["8443"].tcp_forward, "127.0.0.1:9999");
    }

    // Funnel rejected cleanly when ACL capability is missing.
    *mock_state.funnel_enabled.lock().unwrap() = false;
    let (acl_st, _) = call(
        &hub,
        HUB_TOKEN,
        Method::PUT,
        "/api/v2/settings/tailscale",
        Some(json!({"mode": "funnel", "port": 443})),
    )
    .await;
    assert_eq!(acl_st, StatusCode::CONFLICT);
    #[cfg(unix)]
    let _ = std::fs::remove_file(&socket);
}

/// Risk: `LABTETHER_TLS_MODE=tailscale` fails to fetch/cache `.ts.net` certs into `HotCertResolver`
/// or HTTP proxy mode writes the wrong upstream handler.
#[tokio::test]
async fn tailscale_tls_hot_reloads_cert_and_http_proxy_mode_configures_web_handler() {
    let (socket, mock_state, _task) = start_mock_localapi(true, ServeConfig::default()).await;
    let hub = TestHub::start(HUB_TOKEN, "agent-token").await;
    let cache_dir = std::env::temp_dir().join(format!("lt-ts-cert-cache-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&cache_dir);

    hub.state.tailscale().configure(TailscaleConfig {
        socket: socket.clone(),
        target_port: 8080,
        hub_tls_enabled: false,
        tls_passthrough: false,
        cache_dir: Some(cache_dir.clone()),
        initial_mode: None,
        initial_port: 443,
    });

    // 1. Non-passthrough HTTP backend configures Tailscale HTTPS termination + Web proxy.
    let updated = hub
        .state
        .tailscale()
        .apply_serve(
            "admin",
            TailscaleServeUpdate {
                mode: TailscaleServeMode::Funnel,
                port: 443,
            },
        )
        .await
        .expect("apply funnel");
    assert_eq!(updated.serve_mode, TailscaleServeMode::Funnel);
    {
        let cfg = mock_state.serve_config.lock().unwrap();
        assert!(cfg.tcp["443"].https);
        assert_eq!(
            cfg.web["hub01.taildemo.ts.net:443"].handlers["/"].proxy,
            "http://127.0.0.1:8080"
        );
    }

    // 2. `start_tailscale_tls` fetches `.ts.net` cert, caches PEMs, and loads HotCertResolver.
    let pki = shared_test_pki();
    let fallback_certs = pki.server_certs();
    let fallback_key = pki.server_key();
    let (tx, rx) = watch::channel(false);
    let (handle, bg_task, dns) = start_tailscale_tls(
        hub.state.tailscale().clone(),
        fallback_certs,
        fallback_key,
        true,
        rx,
    )
    .await
    .expect("start_tailscale_tls");
    assert_eq!(dns.as_deref(), Some("hub01.taildemo.ts.net"));
    assert!(handle.resolver().has_acme_cert());
    assert!(cache_dir.join("fullchain.pem").is_file());
    assert!(cache_dir.join("privkey.pem").is_file());

    let status = hub.state.tailscale().status().await;
    assert!(status.tls_cert_managed);
    assert!(status.cert_expires_unix.is_some());

    let _ = tx.send(true);
    let _ = bg_task.await;
    let _ = std::fs::remove_dir_all(&cache_dir);
    #[cfg(unix)]
    let _ = std::fs::remove_file(&socket);
}
