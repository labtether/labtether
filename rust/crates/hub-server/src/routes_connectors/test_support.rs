//! Loopback HTTP test server and upstream connector fakes for connector route tests.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Json;
use axum::Router;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use serde_json::json;
use tokio::net::TcpListener;
use tokio::sync::oneshot;

pub(super) struct TestServer {
    addr: SocketAddr,
    shutdown: Option<oneshot::Sender<()>>,
}

impl TestServer {
    pub(super) async fn start(app: Router) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind loopback port");
        let addr = listener.local_addr().expect("local addr");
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
            shutdown: Some(tx),
        }
    }

    pub(super) fn base_url(&self) -> String {
        format!("http://{}", self.addr)
    }

    pub(super) async fn send(
        &self,
        method: &str,
        path: &str,
        token: Option<&str>,
        body: Option<&[u8]>,
    ) -> (u16, Vec<u8>) {
        let addr = self.addr;
        let method = method.to_owned();
        let path = path.to_owned();
        let token = token.map(str::to_owned);
        let body = body.map(<[u8]>::to_vec);
        tokio::task::spawn_blocking(move || {
            raw_http_call(addr, &method, &path, token.as_deref(), body.as_deref())
        })
        .await
        .expect("join blocking http request")
    }
}

impl Drop for TestServer {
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
    token: Option<&str>,
    body: Option<&[u8]>,
) -> (u16, Vec<u8>) {
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(5)).expect("connect");
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .expect("read timeout");
    stream
        .set_write_timeout(Some(Duration::from_secs(5)))
        .expect("write timeout");

    let payload = body.unwrap_or(&[]);
    let mut req = format!("{method} {path} HTTP/1.0\r\nHost: 127.0.0.1\r\nConnection: close\r\n");
    if let Some(bearer) = token {
        req.push_str(&format!("Authorization: Bearer {bearer}\r\n"));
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
    let head = String::from_utf8_lossy(&raw[..split]);
    let status = head
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse::<u16>().ok())
        .expect("http status code");
    (status, raw[split + 4..].to_vec())
}

pub(super) fn mock_proxmox_router(expected_auth: Arc<str>) -> Router {
    Router::new()
        .route("/api2/json/nodes", get(mock_proxmox_nodes))
        .route("/api2/json/nodes/{node}/qemu", get(mock_proxmox_qemu))
        .route("/api2/json/nodes/{node}/lxc", get(mock_proxmox_lxc))
        .with_state(expected_auth)
}

pub(super) fn mock_docker_router(recorded: Arc<Mutex<Vec<String>>>) -> Router {
    Router::new()
        .route("/containers/json", get(mock_docker_containers))
        .route("/containers/{id}/{action}", post(mock_docker_action))
        .with_state(recorded)
}

fn check_pve_auth(headers: &HeaderMap, expected: &str) -> bool {
    headers
        .get(http::header::AUTHORIZATION)
        .and_then(|val| val.to_str().ok())
        == Some(expected)
}

async fn mock_proxmox_nodes(State(expected): State<Arc<str>>, headers: HeaderMap) -> Response {
    if !check_pve_auth(&headers, &expected) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    Json(json!({
        "data": [{"node": "pve01", "status": "online", "cpu": 0.12, "maxcpu": 8}]
    }))
    .into_response()
}

async fn mock_proxmox_qemu(
    State(expected): State<Arc<str>>,
    Path(node): Path<String>,
    headers: HeaderMap,
) -> Response {
    if !check_pve_auth(&headers, &expected) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    if node != "pve01" {
        return StatusCode::NOT_FOUND.into_response();
    }
    Json(json!({
        "data": [{"vmid": 100, "name": "web-01", "status": "running"}]
    }))
    .into_response()
}

async fn mock_proxmox_lxc(
    State(expected): State<Arc<str>>,
    Path(node): Path<String>,
    headers: HeaderMap,
) -> Response {
    if !check_pve_auth(&headers, &expected) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    if node != "pve01" {
        return StatusCode::NOT_FOUND.into_response();
    }
    Json(json!({
        "data": [{"vmid": 200, "name": "dns-01", "status": "running"}]
    }))
    .into_response()
}

async fn mock_docker_containers(
    State(recorded): State<Arc<Mutex<Vec<String>>>>,
    uri: Uri,
) -> Response {
    recorded.lock().expect("lock recorded").push(format!(
        "GET {}",
        uri.path_and_query().map_or("", |pq| pq.as_str())
    ));
    Json(json!([
        {
            "Id": "0123456789abcdef",
            "Names": ["/caddy"],
            "Image": "caddy:2",
            "State": "running",
            "Status": "Up 2 hours",
            "Created": 1700000000,
            "Ports": [],
            "Labels": {}
        }
    ]))
    .into_response()
}

async fn mock_docker_action(
    State(recorded): State<Arc<Mutex<Vec<String>>>>,
    Path((container_id, action)): Path<(String, String)>,
) -> Response {
    recorded
        .lock()
        .expect("lock recorded")
        .push(format!("POST /containers/{container_id}/{action}"));
    StatusCode::NO_CONTENT.into_response()
}
