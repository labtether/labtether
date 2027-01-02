//! Waking a device that is off, over the HTTP route.

use std::sync::{Arc, Mutex};

use http::StatusCode;
use labtether_hub_core::operations::{PowerRequest, PowerRequestStatus};
use labtether_hub_db::{HubStore, MemoryStore, StoredAsset};
use serde_json::json;
use tokio::sync::mpsc;

use super::test_support::{OpsTestServer, encode_json};
use super::{ErrorBody, OpsControlState};
use crate::audit_log::AuditLog;
use crate::devices::Devices;
use crate::ws_broker::{BrokerFrame, CommandReply};

const AUTH: Option<&str> = Some("Bearer api-token");
const MAC: &str = "02:00:5e:00:53:01";

async fn server(hub_can_wake: bool, mac_address: Option<&str>) -> OpsTestServer {
    let store = Arc::new(MemoryStore::new());
    let asset = StoredAsset {
        asset_id: "nas01".to_owned(),
        name: "nas01".to_owned(),
        status: "offline".to_owned(),
        mac_address: mac_address.map(str::to_owned),
        ..StoredAsset::default()
    };
    store.upsert_asset(asset).await.expect("store device");
    let state = OpsControlState::with_token("api-token").with_hub_that_can_wake(hub_can_wake);
    let devices = Devices::new(Arc::clone(state.agents()), store);
    OpsTestServer::start(state.with_devices_and_audit(devices, AuditLog::default())).await
}

/// Connects a device and returns the commands it gets. It says yes to each.
fn connect(
    server: &OpsTestServer,
    asset_id: &str,
    capabilities: &[&str],
) -> Arc<Mutex<Vec<String>>> {
    let (tx, mut rx) = mpsc::channel(8);
    let agents = Arc::clone(server.state.agents());
    let words = capabilities.iter().map(|word| (*word).to_owned()).collect();
    agents
        .register_session(asset_id, "linux", words, tx)
        .expect("register agent");
    let commands = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&commands);
    tokio::spawn(async move {
        while let Some(BrokerFrame::Command {
            request_id,
            command,
        }) = rx.recv().await
        {
            seen.lock().expect("commands").push(command.command);
            let reply = CommandReply {
                status: "ok".to_owned(),
                output: String::new(),
                exit_code: Some(0),
            };
            agents.resolve_reply(&request_id, reply);
        }
    });
    commands
}

async fn wake(server: &OpsTestServer) -> (u16, Vec<u8>) {
    let body = encode_json(&json!({ "action": "wake_on_lan" }));
    let path = "/api/v2/assets/nas01/power";
    server.send("POST", path, AUTH, Some(&body)).await
}

/// Risk: the Wake button never works, because the app does not know MAC addresses and the packet
/// of a Hub in a container does not leave the container.
#[tokio::test]
async fn other_devices_wake_one_for_a_hub_in_a_container() {
    let server = server(false, Some(MAC)).await;
    let helper = connect(&server, "pi01", &["heartbeat", "wake"]);
    let older = connect(&server, "pi02", &["heartbeat"]);
    let itself = connect(&server, "nas01", &["heartbeat", "wake"]);

    let (status, body) = wake(&server).await;
    assert_eq!(status, StatusCode::OK.as_u16());
    let done: PowerRequest = serde_json::from_slice(&body).expect("decode wake");
    assert_eq!(done.status, PowerRequestStatus::Dispatched);
    assert_eq!(done.reason, "Sent by 1 device.");
    let asked = helper.lock().expect("commands").clone();
    assert_eq!(asked, [format!("sysop.power.wake:{MAC}")]);
    assert!(older.lock().expect("commands").is_empty());
    assert!(itself.lock().expect("commands").is_empty());
}

/// Risk: the app says "sent" although nothing can arrive.
#[tokio::test]
async fn a_packet_that_cannot_arrive_is_not_called_sent() {
    for (hub_can_wake, mac, words) in [
        (false, Some(MAC), "A Hub in Docker needs another device"),
        (true, None, "does not know the MAC address of nas01"),
    ] {
        let server = server(hub_can_wake, mac).await;
        let (status, body) = wake(&server).await;
        assert_eq!(status, StatusCode::CONFLICT.as_u16());
        let refusal: ErrorBody = serde_json::from_slice(&body).expect("decode refusal");
        assert!(refusal.error.contains(words), "{}", refusal.error);
    }
}
