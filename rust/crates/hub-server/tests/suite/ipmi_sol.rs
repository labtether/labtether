//! End-to-end tests for pure-Rust IPMI 2.0 RMCP+ SOL and Agent local hardware serial consoles.

use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use http::{Method, StatusCode};
use labtether_hub_server::TestHub;
use labtether_hub_server::data_key::DataKey;
use labtether_hub_server::ipmi::CipherSuite;
use labtether_hub_server::ws_broker::BrokerFrame;
use labtether_protocol::HeartbeatData;
use serde_json::json;
use tokio::time::{sleep, timeout};
use tokio_tungstenite::tungstenite::Message;

use crate::access_removal::{HUB_TOKEN, Socket, open, operator, post};
use crate::http_calls::call;
use crate::mock_bmc::MockBmc;

const AGENT_TOKEN: &str = "agent-token";
const WAIT: Duration = Duration::from_secs(6);

async fn start_hub() -> TestHub {
    let hub = TestHub::start(HUB_TOKEN, AGENT_TOKEN).await;
    let key = data_encoding::BASE64.encode(&[9; 32]);
    hub.state.key().set(DataKey::parse(&key));
    hub
}

async fn read_until(socket: &mut Socket, needle: &[u8]) -> Vec<u8> {
    let mut got = Vec::new();
    let deadline = tokio::time::Instant::now() + WAIT;
    while !got.windows(needle.len()).any(|w| w == needle) {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        match timeout(left, socket.next())
            .await
            .expect("timed out waiting for console output")
        {
            Some(Ok(Message::Binary(bytes))) => got.extend_from_slice(&bytes),
            other => panic!(
                "expected binary output containing {:?}, got {other:?}",
                String::from_utf8_lossy(needle)
            ),
        }
    }
    got
}

/// Risk: IPMI RMCP+ auth, Cipher Suite 17 -> 3 fallback, encrypted SOL streaming, BREAK, or
/// secret redaction breaks against a real RMCP+ BMC.
#[tokio::test]
async fn ipmi_sol_crud_cipher_fallback_live_websocket_and_break() {
    let hub = start_hub().await;
    let bmc17 = MockBmc::start(vec![CipherSuite::Sha256Aes128], "admin", "bmc-secret-17").await;
    let bmc3 = MockBmc::start(vec![CipherSuite::Sha1Aes128], "admin", "bmc-secret-03").await;

    // 1. Test Cipher Suite 17 + wrong password rejection + automatic fallback to Suite 3.
    let (status, ok17) = call(
        &hub,
        HUB_TOKEN,
        Method::POST,
        "/api/v2/consoles/test",
        Some(json!({
            "kind": "ipmi_sol",
            "name": "pve01 BMC",
            "host": "127.0.0.1",
            "port": bmc17.addr.port(),
            "username": "admin",
            "password": "bmc-secret-17",
            "cipher_suite": 0
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{ok17}");
    assert_eq!(ok17["ok"], json!(true), "{ok17}");
    assert_eq!(ok17["cipher_suite"], json!(17));

    let (_, bad_pw) = call(
        &hub,
        HUB_TOKEN,
        Method::POST,
        "/api/v2/consoles/test",
        Some(json!({
            "kind": "ipmi_sol",
            "name": "pve01 BMC",
            "host": "127.0.0.1",
            "port": bmc17.addr.port(),
            "username": "admin",
            "password": "wrong-password",
            "cipher_suite": 17
        })),
    )
    .await;
    assert_eq!(bad_pw["ok"], json!(false), "{bad_pw}");
    assert_eq!(bad_pw["field"], json!("password"), "{bad_pw}");

    let (_, fallback3) = call(
        &hub,
        HUB_TOKEN,
        Method::POST,
        "/api/v2/consoles/test",
        Some(json!({
            "kind": "ipmi_sol",
            "name": "legacy BMC",
            "host": "127.0.0.1",
            "port": bmc3.addr.port(),
            "username": "admin",
            "password": "bmc-secret-03",
            "cipher_suite": 0
        })),
    )
    .await;
    assert_eq!(fallback3["ok"], json!(true), "{fallback3}");
    assert_eq!(fallback3["cipher_suite"], json!(3));

    // 2. Create IPMI console and confirm password is never returned or logged.
    let (status, created) = call(
        &hub,
        HUB_TOKEN,
        Method::POST,
        "/api/v2/consoles",
        Some(json!({
            "kind": "ipmi_sol",
            "name": "pve01 BMC",
            "host": "127.0.0.1",
            "port": bmc17.addr.port(),
            "username": "admin",
            "password": "bmc-secret-17",
            "cipher_suite": 0
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    assert!(!created.to_string().contains("bmc-secret-17"));
    let console_id = created["id"].as_str().expect("console id").to_owned();

    let (_, listed) = call(&hub, HUB_TOKEN, Method::GET, "/api/v2/consoles", None).await;
    assert!(!listed.to_string().contains("bmc-secret-17"));
    let (_, audit) = call(&hub, HUB_TOKEN, Method::GET, "/api/v2/audit", None).await;
    assert!(!audit.to_string().contains("bmc-secret-17"));

    // 3. RBAC: operator may list/open/break but cannot create or delete; viewer is forbidden.
    let (_, op_token) = operator(&hub, "op1").await;
    let (op_del, _) = call(
        &hub,
        &op_token,
        Method::DELETE,
        &format!("/api/v2/consoles/{console_id}"),
        None,
    )
    .await;
    assert_eq!(op_del, StatusCode::FORBIDDEN);
    let viewer_key = post(
        &hub,
        HUB_TOKEN,
        "/api/v2/api-keys",
        json!({"name": "viewer", "role": "viewer", "scopes": ["terminal:read"]}),
    )
    .await;
    let viewer_token = viewer_key["secret"].as_str().unwrap().to_owned();
    let (v_list, _) = call(&hub, &viewer_token, Method::GET, "/api/v2/consoles", None).await;
    assert_eq!(v_list, StatusCode::FORBIDDEN);

    // 4. Operator opens live SOL session -> bidirectional encrypted I/O + BREAK + clean close.
    let (open_status, opened) = call(
        &hub,
        &op_token,
        Method::POST,
        &format!("/api/v2/consoles/{console_id}/open"),
        Some(json!({"cols": 100, "rows": 30})),
    )
    .await;
    assert_eq!(open_status, StatusCode::CREATED, "{opened}");
    let session_id = opened["session_id"]
        .as_str()
        .expect("session id")
        .to_owned();

    let mut ws = open(
        &hub,
        &op_token,
        &format!("/api/v2/terminal/{session_id}/ws"),
    )
    .await;
    read_until(&mut ws, b"BMC-SOL-READY\r\n").await;

    ws.send(Message::binary(b"uname -a\r".to_vec()))
        .await
        .expect("send input");
    read_until(&mut ws, b"ECHO:uname -a\r").await;

    let (brk_status, _) = call(
        &hub,
        &op_token,
        Method::POST,
        &format!("/api/v2/terminal/{session_id}/break"),
        None,
    )
    .await;
    assert_eq!(brk_status, StatusCode::NO_CONTENT);
    read_until(&mut ws, b"[BREAK-ACK]\r\n").await;
    assert_eq!(bmc17.breaks_received(), 1);

    ws.close(None).await.expect("close ws");
    for _ in 0..50 {
        if bmc17.was_deactivated() && bmc17.was_closed() {
            break;
        }
        sleep(Duration::from_millis(30)).await;
    }
    assert!(
        bmc17.was_deactivated(),
        "SOL payload should deactivate on close"
    );
    assert!(bmc17.was_closed(), "RMCP+ session should close on exit");

    // 5. Admin deletes console.
    let (del_status, _) = call(
        &hub,
        HUB_TOKEN,
        Method::DELETE,
        &format!("/api/v2/consoles/{console_id}"),
        None,
    )
    .await;
    assert_eq!(del_status, StatusCode::NO_CONTENT);
    let (_, after) = call(&hub, HUB_TOKEN, Method::GET, "/api/v2/consoles", None).await;
    assert_eq!(after, json!([]));
}

/// Risk: serial console allows arbitrary file paths or fails to route device_path, baud_rate, and
/// BREAK frames to the target Agent over WebSocket.
#[tokio::test]
async fn serial_console_routes_device_path_baud_and_break_to_agent() {
    let hub = start_hub().await;
    let mut agent = open(&hub, AGENT_TOKEN, "/api/v2/agents/ws").await;
    let register = serde_json::to_string(&BrokerFrame::Register {
        asset_id: "router-host".to_owned(),
        platform: "linux".to_owned(),
        capabilities: vec!["terminal".to_owned()],
    })
    .unwrap();
    agent.send(Message::text(register)).await.unwrap();
    let hb = serde_json::to_string(&BrokerFrame::Heartbeat {
        data: HeartbeatData {
            name: "router-host".to_owned(),
            status: "online".to_owned(),
            ..HeartbeatData::default()
        },
    })
    .unwrap();
    agent.send(Message::text(hb)).await.unwrap();
    sleep(Duration::from_millis(120)).await;

    // Reject path traversal / non-serial file.
    let (bad_status, bad_body) = call(
        &hub,
        HUB_TOKEN,
        Method::POST,
        "/api/v2/consoles",
        Some(json!({
            "kind": "serial",
            "name": "bad",
            "asset_id": "router-host",
            "device_path": "/etc/passwd",
            "baud_rate": 115200
        })),
    )
    .await;
    assert_eq!(bad_status, StatusCode::BAD_REQUEST, "{bad_body}");
    assert_eq!(bad_body["field"], json!("device_path"));

    // Create valid hardware serial console.
    let (status, created) = call(
        &hub,
        HUB_TOKEN,
        Method::POST,
        "/api/v2/consoles",
        Some(json!({
            "kind": "serial",
            "name": "Core Switch",
            "asset_id": "router-host",
            "device_path": "/dev/ttyUSB0",
            "baud_rate": 9600
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let id = created["id"].as_str().unwrap().to_owned();

    // Open serial console and confirm Agent receives device_path + baud_rate.
    let open_path = format!("/api/v2/consoles/{id}/open");
    let open_fut = call(
        &hub,
        HUB_TOKEN,
        Method::POST,
        &open_path,
        Some(json!({"cols": 80, "rows": 24})),
    );
    let agent_fut = async {
        loop {
            let msg = timeout(WAIT, agent.next()).await.unwrap().unwrap().unwrap();
            let Message::Text(text) = msg else { continue };
            match serde_json::from_str::<BrokerFrame>(text.as_str()).unwrap() {
                BrokerFrame::Registered { .. } => {}
                BrokerFrame::TerminalStart {
                    session_id,
                    serial_device,
                    baud_rate,
                    ..
                } => {
                    assert_eq!(serial_device.as_deref(), Some("/dev/ttyUSB0"));
                    assert_eq!(baud_rate, Some(9600));
                    let ok = serde_json::to_string(&BrokerFrame::TerminalStarted {
                        session_id: session_id.clone(),
                    })
                    .unwrap();
                    agent.send(Message::text(ok)).await.unwrap();
                    return session_id;
                }
                other => panic!("unexpected frame {other:?}"),
            }
        }
    };
    let ((open_status, opened), sid) = tokio::join!(open_fut, agent_fut);
    assert_eq!(open_status, StatusCode::CREATED, "{opened}");
    assert_eq!(opened["session_id"], json!(sid));

    let _ws = open(&hub, HUB_TOKEN, &format!("/api/v2/terminal/{sid}/ws")).await;
    let (brk_status, _) = call(
        &hub,
        HUB_TOKEN,
        Method::POST,
        &format!("/api/v2/terminal/{sid}/break"),
        None,
    )
    .await;
    assert_eq!(brk_status, StatusCode::NO_CONTENT);

    let msg = timeout(WAIT, agent.next()).await.unwrap().unwrap().unwrap();
    let Message::Text(text) = msg else {
        panic!("expected text break frame");
    };
    assert_eq!(
        serde_json::from_str::<BrokerFrame>(text.as_str()).unwrap(),
        BrokerFrame::TerminalBreak { session_id: sid }
    );
}
