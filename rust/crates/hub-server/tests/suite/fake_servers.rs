//! Stand-ins for Proxmox VE and Portainer over HTTPS, with answers in the format of their API
//! documentation.

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use axum::extract::{Path, Request, State};
use axum::http::{HeaderMap, StatusCode};
use axum::middleware::{Next, from_fn_with_state};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

use crate::fake_docker::{acceptor, docker_routes, serve};

pub const TOKEN_ID: &str = "labtether@pve!hub";
pub const SECRET: &str = "11111111-2222-3333-4444-555555555555";
pub const PORTAINER_KEY: &str = "ptr_demo";

/// A server that wrote down the credentials it was sent.
pub struct FakeServer {
    addr: SocketAddr,
    server: JoinHandle<()>,
    credentials: Arc<Mutex<Vec<String>>>,
}

#[derive(Clone)]
struct Door {
    header: &'static str,
    expected: String,
    credentials: Arc<Mutex<Vec<String>>>,
}

impl FakeServer {
    pub async fn proxmox() -> Self {
        let expected = format!("PVEAPIToken={TOKEN_ID}={SECRET}");
        Self::start("authorization", expected, proxmox_routes()).await
    }

    pub async fn portainer() -> Self {
        let expected = PORTAINER_KEY.to_owned();
        Self::start("x-api-key", expected, portainer_routes()).await
    }

    async fn start(header: &'static str, expected: String, app: Router) -> Self {
        let credentials = Arc::default();
        let door = Door {
            header,
            expected,
            credentials: Arc::clone(&credentials),
        };
        let app = app.layer(from_fn_with_state(door, check));
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("address");
        let server = tokio::spawn(serve(listener, app, Some(acceptor(false))));
        Self {
            addr,
            server,
            credentials,
        }
    }

    pub fn address(&self) -> String {
        format!("https://{}", self.addr)
    }

    /// Whether any request came with a credential.
    pub fn was_sent_a_credential(&self) -> bool {
        !self.credentials.lock().expect("credentials").is_empty()
    }

    pub async fn go_down(self) {
        self.server.abort();
        let _ = self.server.await;
    }
}

async fn check(
    State(door): State<Door>,
    headers: HeaderMap,
    request: Request,
    next: Next,
) -> Response {
    let sent = headers.get(door.header).and_then(|it| it.to_str().ok());
    if let Some(sent) = sent {
        let mut all = door.credentials.lock().expect("credentials");
        all.push(sent.to_owned());
    }
    if sent == Some(&door.expected) {
        next.run(request).await
    } else {
        StatusCode::UNAUTHORIZED.into_response()
    }
}

type Guests = Arc<Mutex<Vec<(u64, &'static str, &'static str, &'static str)>>>;

/// One node with a VM, a container that nobody can start, and a pool.
fn proxmox_routes() -> Router {
    let guests: Guests = Arc::new(Mutex::new(vec![
        (201, "qemu", "web01", "running"),
        (202, "lxc", "dns01", "stopped"),
    ]));
    Router::new()
        .route(
            "/api2/json/version",
            get(|| async {
                Json(json!({"data": {"version": "9.1.4", "release": "9.1", "repoid": "5ac30304"}}))
            }),
        )
        .route("/api2/json/cluster/resources", get(resources))
        .route(
            "/api2/json/nodes/pve01/{kind}/{vmid}/status/{action}",
            post(power),
        )
        .route(
            "/api2/json/nodes/pve01/tasks/{upid}/status",
            get(|Path(upid): Path<String>| async move {
                let failed = upid.contains(":202:");
                let exit = if failed {
                    "storage 'tank' is not online"
                } else {
                    "OK"
                };
                Json(json!({"data": {"status": "stopped", "exitstatus": exit, "upid": upid}}))
            }),
        )
        .with_state(guests)
}

async fn resources(State(guests): State<Guests>) -> Json<Value> {
    let guests = guests.lock().expect("guests");
    let mut all = vec![
        json!({"id": "node/pve01", "type": "node", "node": "pve01", "status": "online",
            "cpu": 0.12, "maxcpu": 8, "mem": 8_000_000_000_u64, "maxmem": 32_000_000_000_u64}),
        json!({"id": "storage/pve01/tank", "type": "storage", "node": "pve01",
            "storage": "tank", "status": "available", "plugintype": "zfspool",
            "disk": 300, "maxdisk": 1000, "shared": 0}),
    ];
    all.extend(guests.iter().map(|(vmid, kind, name, status)| {
        json!({"id": format!("{kind}/{vmid}"), "type": kind, "node": "pve01", "vmid": vmid,
            "name": name, "status": status, "template": 0})
    }));
    Json(json!({ "data": all }))
}

async fn power(
    State(guests): State<Guests>,
    Path((_, vmid, action)): Path<(String, u64, String)>,
) -> Json<Value> {
    let mut guests = guests.lock().expect("guests");
    if let Some(guest) = guests.iter_mut().find(|it| it.0 == vmid && vmid != 202) {
        guest.3 = if action == "stop" || action == "shutdown" {
            "stopped"
        } else {
            "running"
        };
    }
    let upid = format!("UPID:pve01:0000A1B2:00C3D4E5:6789ABCD:qm{action}:{vmid}:{TOKEN_ID}:");
    Json(json!({ "data": upid }))
}

/// A server with one Docker environment and an edge agent that is away.
fn portainer_routes() -> Router {
    Router::new()
        .route(
            "/api/system/status",
            get(|| async { Json(json!({"Version": "2.39.0", "InstanceID": "demo"})) }),
        )
        .route(
            "/api/endpoints",
            get(|| async {
                Json(json!([
                    {"Id": 3, "Name": "docker01", "Type": 1, "Status": 1, "Heartbeat": false,
                        "LastCheckInDate": 0, "URL": "unix:///var/run/docker.sock"},
                    {"Id": 7, "Name": "edge01", "Type": 4, "Status": 1, "Heartbeat": false,
                        "LastCheckInDate": 1_700_000_000, "URL": ""},
                ]))
            }),
        )
        .nest("/api/endpoints/3/docker", docker_routes())
}
