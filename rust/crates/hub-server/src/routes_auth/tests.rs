//! Loopback HTTP integration tests for the auth, enrollment, and certificate sub-router.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::Duration;

use http::StatusCode;
use labtether_hub_core::auth::Role;
use labtether_hub_core::secrets::AgentCertificateRecord;
use labtether_hub_db::unix_now;
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::sync::oneshot;

use super::{
    AuthApiState, AuthKind, CreateEnrollmentTokenResponse, EnrollmentTokenSummary, LoginRequest,
    LoginResponse, LogoutResponse, MeResponse, auth_router,
};

struct AuthTestServer {
    addr: SocketAddr,
    state: AuthApiState,
    shutdown: Option<oneshot::Sender<()>>,
}

impl AuthTestServer {
    async fn start(state: AuthApiState) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind loopback port");
        let addr = listener.local_addr().expect("local addr");
        let app = auth_router(state.clone());
        let (tx, rx) = oneshot::channel();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app)
                .with_graceful_shutdown(async {
                    let _ = rx.await;
                })
                .await;
        });
        Self {
            addr,
            state,
            shutdown: Some(tx),
        }
    }

    async fn send(
        &self,
        method: &str,
        path: &str,
        auth_header: Option<&str>,
        body: Option<&[u8]>,
    ) -> (u16, String, Vec<u8>) {
        let addr = self.addr;
        let method = method.to_owned();
        let path = path.to_owned();
        let auth_header = auth_header.map(str::to_owned);
        let body = body.map(<[u8]>::to_vec);
        tokio::task::spawn_blocking(move || {
            raw_http_call(
                addr,
                &method,
                &path,
                auth_header.as_deref(),
                body.as_deref(),
            )
        })
        .await
        .expect("join blocking http request")
    }
}

impl Drop for AuthTestServer {
    fn drop(&mut self) {
        if let Some(tx) = self.shutdown.take() {
            let _ = tx.send(());
        }
    }
}

fn raw_http_call(
    addr: SocketAddr,
    method: &str,
    path: &str,
    auth_header: Option<&str>,
    body: Option<&[u8]>,
) -> (u16, String, Vec<u8>) {
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(5)).expect("connect");
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .expect("read timeout");
    stream
        .set_write_timeout(Some(Duration::from_secs(5)))
        .expect("write timeout");

    let payload = body.unwrap_or(&[]);
    let mut req = format!("{method} {path} HTTP/1.0\r\nHost: 127.0.0.1\r\nConnection: close\r\n");
    if let Some(auth) = auth_header {
        req.push_str(&format!("Authorization: {auth}\r\n"));
    }
    if body.is_some() {
        req.push_str(&format!(
            "Content-Type: application/json\r\nContent-Length: {}\r\n",
            payload.len()
        ));
    }
    req.push_str("\r\n");

    stream
        .write_all(req.as_bytes())
        .expect("write request head");
    if !payload.is_empty() {
        stream.write_all(payload).expect("write request body");
    }
    stream.flush().expect("flush request");

    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).expect("read response");
    let split = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .expect("http header terminator");
    let head = String::from_utf8_lossy(&raw[..split]).into_owned();
    let status = head
        .lines()
        .next()
        .and_then(|line| line.split_ascii_whitespace().nth(1))
        .and_then(|code| code.parse::<u16>().ok())
        .expect("parse http status");
    (status, head, raw[split + 4..].to_vec())
}

fn encode_json(value: &Value) -> Vec<u8> {
    serde_json::to_vec(value).expect("encode json request")
}

fn has_no_store(head: &str) -> bool {
    head.to_ascii_lowercase()
        .contains("cache-control: no-store")
}

fn sample_fingerprint(byte: u8) -> String {
    [byte; 32]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>()
}

/// Risk: session tokens remaining valid after logout, leaking secrets via Debug
/// or cacheable responses, or failing to identify the caller break session auth.
#[tokio::test]
async fn login_me_logout_and_static_token_identity_lifecycle() {
    let state = AuthApiState::new("bootstrap-api-token");
    let admin = state
        .seed_admin_user("admin-demo", "lab-test-pass-01")
        .expect("seed admin");
    let server = AuthTestServer::start(state).await;

    let (status, _, body) = server
        .send(
            "GET",
            "/api/v2/auth/me",
            Some("Bearer bootstrap-api-token"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK.as_u16());
    let static_me: MeResponse = serde_json::from_slice(&body).expect("decode static me");
    assert_eq!(static_me.auth_kind, AuthKind::ApiToken);
    assert_eq!(static_me.role, Role::Admin);

    let login_req = LoginRequest {
        username: "admin-demo".to_owned(),
        password: "lab-test-pass-01".to_owned(),
    };
    assert!(!format!("{login_req:?}").contains(&login_req.password));

    let payload = encode_json(&json!({
        "username": "admin-demo",
        "password": "lab-test-pass-01"
    }));
    let before = unix_now();
    let (status, head, body) = server
        .send("POST", "/api/v2/auth/login", None, Some(&payload))
        .await;
    assert_eq!(status, StatusCode::OK.as_u16());
    assert!(has_no_store(&head));
    let logged_in: LoginResponse = serde_json::from_slice(&body).expect("decode login");
    assert!(!logged_in.token.is_empty());
    assert_eq!(logged_in.user_id, admin.id);
    assert_eq!(logged_in.username, "admin-demo");
    assert_eq!(logged_in.role, Role::Admin);
    assert!(logged_in.expires_unix > before);
    assert!(!format!("{logged_in:?}").contains(&logged_in.token));

    let session_auth = format!("Bearer {}", logged_in.token);
    let (status, _, body) = server
        .send("GET", "/api/v2/auth/me", Some(&session_auth), None)
        .await;
    assert_eq!(status, StatusCode::OK.as_u16());
    let session_me: MeResponse = serde_json::from_slice(&body).expect("decode session me");
    assert_eq!(session_me.principal_id, admin.id);
    assert_eq!(session_me.username, "admin-demo");
    assert_eq!(session_me.role, Role::Admin);
    assert_eq!(session_me.auth_kind, AuthKind::Session);

    // Static API tokens are not sessions and cannot be revoked via session logout.
    let (status, _, _) = server
        .send(
            "POST",
            "/api/v2/auth/logout",
            Some("Bearer bootstrap-api-token"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED.as_u16());

    let (status, _, body) = server
        .send("POST", "/api/v2/auth/logout", Some(&session_auth), None)
        .await;
    assert_eq!(status, StatusCode::OK.as_u16());
    let logout: LogoutResponse = serde_json::from_slice(&body).expect("decode logout");
    assert!(logout.revoked);

    let (status, _, _) = server
        .send("GET", "/api/v2/auth/me", Some(&session_auth), None)
        .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED.as_u16());
}

/// Risk: accepting wrong passwords, unknown users, or disabled accounts permits
/// unauthorized session creation or keeps revoked access alive.
#[tokio::test]
async fn wrong_password_unknown_user_and_disabled_user_return_401() {
    let state = AuthApiState::new("bootstrap-api-token");
    let viewer = {
        let guard = state.auth().write().expect("auth write lock");
        guard
            .create_user("viewer-demo", "viewer-demo", Role::Viewer, "viewer-pass-01")
            .expect("seed viewer")
    };
    let server = AuthTestServer::start(state).await;

    for bad_creds in [
        json!({"username": "viewer-demo", "password": "wrong-password"}),
        json!({"username": "no-such-user", "password": "viewer-pass-01"}),
    ] {
        let body = encode_json(&bad_creds);
        let (status, _, _) = server
            .send("POST", "/api/v2/auth/login", None, Some(&body))
            .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED.as_u16());
    }

    let ok_body = encode_json(&json!({
        "username": "viewer-demo",
        "password": "viewer-pass-01"
    }));
    let (status, _, body) = server
        .send("POST", "/api/v2/auth/login", None, Some(&ok_body))
        .await;
    assert_eq!(status, StatusCode::OK.as_u16());
    let logged_in: LoginResponse = serde_json::from_slice(&body).expect("decode viewer login");
    let viewer_auth = format!("Bearer {}", logged_in.token);

    // Non-admin session is rejected with 403 before parsing malformed request JSON.
    let (status, _, _) = server
        .send(
            "POST",
            "/api/v2/enrollment/tokens",
            Some(&viewer_auth),
            Some(b"{not-json"),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN.as_u16());

    {
        let guard = server.state.auth().write().expect("auth write lock");
        guard
            .set_user_disabled(&viewer.id, true)
            .expect("disable viewer");
    }

    let (status, _, _) = server
        .send("POST", "/api/v2/auth/login", None, Some(&ok_body))
        .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED.as_u16());

    let (status, _, _) = server
        .send("GET", "/api/v2/auth/me", Some(&viewer_auth), None)
        .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED.as_u16());
}

/// Risk: parsing JSON before verifying Bearer auth leaks validation details and
/// lets unauthenticated callers probe protected routes.
#[tokio::test]
async fn protected_routes_reject_missing_or_invalid_bearer_before_body_parsing() {
    let server = AuthTestServer::start(AuthApiState::new("bootstrap-api-token")).await;
    let protected = [
        ("POST", "/api/v2/auth/logout"),
        ("GET", "/api/v2/auth/me"),
        ("POST", "/api/v2/enrollment/tokens"),
        ("GET", "/api/v2/enrollment/tokens"),
        ("DELETE", "/api/v2/enrollment/tokens/tok-1"),
        ("GET", "/api/v2/certs"),
        ("POST", "/api/v2/certs/node-01/revoke"),
    ];

    for (method, path) in protected {
        let (missing, _, _) = server.send(method, path, None, Some(b"{not-json")).await;
        assert_eq!(
            missing,
            StatusCode::UNAUTHORIZED.as_u16(),
            "{method} {path}"
        );
        for bad_auth in ["Bearer ", "Bearer wrong", "Basic dXNlcjpwYXNz"] {
            let (status, _, _) = server
                .send(method, path, Some(bad_auth), Some(b"{not-json"))
                .await;
            assert_eq!(
                status,
                StatusCode::UNAUTHORIZED.as_u16(),
                "{method} {path} auth={bad_auth:?}"
            );
        }
    }

    server.state.revoke_token("bootstrap-api-token");
    let (status, _, _) = server
        .send(
            "GET",
            "/api/v2/auth/me",
            Some("Bearer bootstrap-api-token"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED.as_u16());
}

/// Risk: leaking enrollment token secrets in listings, permitting token replay,
/// failing to revoke tokens/certs, or masking missing IDs enables rogue agents.
#[tokio::test]
async fn enrollment_token_lifecycle_replay_rejection_and_cert_revocation() {
    let server = AuthTestServer::start(AuthApiState::new("bootstrap-api-token")).await;
    let auth = Some("Bearer bootstrap-api-token");

    let create_req = encode_json(&json!({"label": "edge-01", "ttl_seconds": 300}));
    let (status, head, body) = server
        .send("POST", "/api/v2/enrollment/tokens", auth, Some(&create_req))
        .await;
    assert_eq!(status, StatusCode::CREATED.as_u16());
    assert!(has_no_store(&head));
    let created: CreateEnrollmentTokenResponse =
        serde_json::from_slice(&body).expect("decode created token");
    assert!(!created.token.is_empty());
    assert_eq!(created.label, "edge-01");
    assert!(!format!("{created:?}").contains(&created.token));

    let (status, _, body) = server
        .send("GET", "/api/v2/enrollment/tokens", auth, None)
        .await;
    assert_eq!(status, StatusCode::OK.as_u16());
    let list_text = String::from_utf8_lossy(&body);
    assert!(!list_text.contains(&created.token));
    assert!(!list_text.contains("token_hash"));
    let listed: Vec<EnrollmentTokenSummary> = serde_json::from_slice(&body).expect("decode list");
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].id, created.id);
    assert_eq!(listed[0].label, "edge-01");
    assert!(!listed[0].revoked);

    let fp = sample_fingerprint(0xaa);
    let enroll_req = encode_json(&json!({
        "enrollment_token": created.token,
        "asset_id": "Node-01",
        "subject": "CN=node-01",
        "fingerprint_sha256": fp
    }));
    let (status, head, body) = server
        .send("POST", "/api/v2/enrollment/enroll", None, Some(&enroll_req))
        .await;
    assert_eq!(status, StatusCode::CREATED.as_u16());
    assert!(has_no_store(&head));
    let cert: AgentCertificateRecord = serde_json::from_slice(&body).expect("decode cert");
    assert_eq!(cert.asset_id, "node-01");
    assert_eq!(cert.subject, "CN=node-01");
    assert_eq!(cert.fingerprint_sha256, fp);
    assert!(!cert.revoked);

    let (replay_status, _, _) = server
        .send("POST", "/api/v2/enrollment/enroll", None, Some(&enroll_req))
        .await;
    assert_eq!(replay_status, StatusCode::CONFLICT.as_u16());

    let (status, _, body) = server.send("GET", "/api/v2/certs", auth, None).await;
    assert_eq!(status, StatusCode::OK.as_u16());
    let certs: Vec<AgentCertificateRecord> = serde_json::from_slice(&body).expect("decode certs");
    assert_eq!(certs, vec![cert]);

    let (status, _, body) = server
        .send("POST", "/api/v2/certs/node-01/revoke", auth, None)
        .await;
    assert_eq!(status, StatusCode::OK.as_u16());
    let revoked_cert: AgentCertificateRecord =
        serde_json::from_slice(&body).expect("decode revoked cert");
    assert!(revoked_cert.revoked);
    assert!(revoked_cert.revoked_unix.is_some());

    let (missing_cert, _, _) = server
        .send("POST", "/api/v2/certs/missing-node/revoke", auth, None)
        .await;
    assert_eq!(missing_cert, StatusCode::NOT_FOUND.as_u16());

    let (missing_tok, _, _) = server
        .send("DELETE", "/api/v2/enrollment/tokens/missing-id", auth, None)
        .await;
    assert_eq!(missing_tok, StatusCode::NOT_FOUND.as_u16());

    let second_req = encode_json(&json!({"label": "edge-02"}));
    let (status, _, body) = server
        .send("POST", "/api/v2/enrollment/tokens", auth, Some(&second_req))
        .await;
    assert_eq!(status, StatusCode::CREATED.as_u16());
    let second: CreateEnrollmentTokenResponse =
        serde_json::from_slice(&body).expect("decode second token");
    let del_path = format!("/api/v2/enrollment/tokens/{}", second.id);
    let (status, _, body) = server.send("DELETE", &del_path, auth, None).await;
    assert_eq!(status, StatusCode::OK.as_u16());
    let revoked_tok: EnrollmentTokenSummary =
        serde_json::from_slice(&body).expect("decode revoked token");
    assert!(revoked_tok.revoked);

    let use_revoked = encode_json(&json!({
        "enrollment_token": second.token,
        "asset_id": "node-02",
        "subject": "CN=node-02",
        "fingerprint_sha256": sample_fingerprint(0xbb)
    }));
    let (status, _, _) = server
        .send(
            "POST",
            "/api/v2/enrollment/enroll",
            None,
            Some(&use_revoked),
        )
        .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED.as_u16());
}
