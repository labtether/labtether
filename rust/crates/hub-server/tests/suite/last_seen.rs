//! "Offline since" of devices that a connector reports, for each connector that can report
//! one as offline.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use axum::routing::get;
use axum::{Json, Router};
use http::{Method, StatusCode};
use labtether_client_core::NodeSummary;
use labtether_connector_proxmox::ProxmoxConfig;
use labtether_hub_server::TestHub;
use labtether_hub_server::daemons::collector::ConnectorTarget;
use serde_json::{Value, json};
use tokio::net::TcpListener;

use crate::http_calls::call;

pub const HUB_TOKEN: &str = "hub-api-token";
const DEVICES: [(&str, &str); 2] = [
    ("proxmox:pve:node:pve01", "proxmox:pve:node:pve02"),
    ("portainer:docker:endpoint:1", "portainer:docker:endpoint:2"),
];

/// Proxmox and Portainer with two devices each. The second one is always offline.
async fn serve(online: Arc<AtomicBool>) -> String {
    let proxmox = Arc::clone(&online);
    let app = Router::new()
        .route(
            "/api2/json/nodes",
            get(move || async move {
                let first = if proxmox.load(Ordering::SeqCst) {
                    "online"
                } else {
                    "offline"
                };
                Json(json!({"data": [{"node": "pve01", "status": first},
                    {"node": "pve02", "status": "offline"}]}))
            }),
        )
        .route(
            "/api/endpoints",
            get(move || async move {
                let first = if online.load(Ordering::SeqCst) { 1 } else { 2 };
                Json(json!([{"Id": 1, "Name": "docker01", "Status": first},
                    {"Id": 2, "Name": "docker02", "Status": 2}]))
            }),
        );
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("address");
    tokio::spawn(async move { axum::serve(listener, app).await });
    format!("http://{addr}")
}

/// Polls both connectors at `now` and checks what the Hub says about each device.
async fn poll(hub: &TestHub, url: &str, now: i64, status: &str, last_seen: i64) {
    let targets = [
        ConnectorTarget::Proxmox {
            id: "pve".to_owned(),
            name: "pve".to_owned(),
            config: ProxmoxConfig {
                base_url: url.to_owned(),
                token_id: "monitor@pam!hub".to_owned(),
                token_secret: "secret".to_owned(),
                ca_pem: None,
                strict_pq: false,
            },
        },
        ConnectorTarget::Portainer {
            id: "docker".to_owned(),
            name: "docker".to_owned(),
            base_url: url.to_owned(),
            api_key: "secret".to_owned(),
            ca_pem: None,
            strict_pq: false,
        },
    ];
    for target in targets {
        let registered = hub.state.collector().register_target(target);
        registered.expect("register");
    }
    for polled in hub.state.collector().poll_once(now).await {
        assert!(polled.ok, "{polled:?}");
    }
    let (code, nodes) = call(hub, HUB_TOKEN, Method::GET, "/api/v2/nodes", None).await;
    assert_eq!(code, StatusCode::OK);
    let read: Vec<NodeSummary> = serde_json::from_value(nodes.clone()).expect("client reads it");
    for (device, never_online) in DEVICES {
        let find = |id: &str| {
            let node = nodes.as_array().expect("list").iter();
            let mut node = node.filter(|node| node["asset_id"] == id);
            node.next().expect("device").clone()
        };
        let node = find(device);
        assert_eq!(node["status"], status, "{device} at {now}");
        assert_eq!(node["last_seen_unix"], last_seen, "{device} at {now}");
        let node = find(never_online);
        assert_eq!(node["status"], "offline", "{never_online}");
        assert_eq!(node.get("last_seen_unix"), Some(&Value::Null));
        let mut known = read.iter().filter(|node| node.asset_id == never_online);
        assert_eq!(known.next().expect("device").last_seen_unix, 0);
    }
}

/// `start` starts a Hub on the same database each time.
pub async fn keeps_the_last_online_time(start: impl AsyncFn() -> TestHub) {
    let online = Arc::new(AtomicBool::new(true));
    let url = serve(Arc::clone(&online)).await;
    let hub = start().await;
    poll(&hub, &url, 1_000, "online", 1_000).await;
    online.store(false, Ordering::SeqCst);
    poll(&hub, &url, 1_060, "offline", 1_000).await;
    poll(&hub, &url, 1_120, "offline", 1_000).await;
    drop(hub);

    let hub = start().await;
    poll(&hub, &url, 1_180, "offline", 1_000).await;
    online.store(true, Ordering::SeqCst);
    poll(&hub, &url, 1_240, "online", 1_240).await;
}
