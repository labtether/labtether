//! Real end-to-end integration test against an in-process Hub server (no HTTP mocks).

use labtether_client_core::{ClientError, HubClient};
use labtether_hub_server::TestHub;
use labtether_mobile_ffi::MobileHubClient;
use labtether_protocol::HeartbeatData;

/// Risk: wire, auth, or routing regressions between Hub, agent heartbeats, desktop client,
/// and the iOS FFI boundary break core inventory visibility or admit revoked tokens.
#[tokio::test]
async fn hub_heartbeat_auth_revocation_and_client_round_trip() {
    let hub = TestHub::start("api-token-test", "agent-token-test").await;
    let unauth = HubClient::new(&hub.base_url(), None).unwrap();
    let authed = HubClient::new(&hub.base_url(), Some("api-token-test".to_owned())).unwrap();

    let health = unauth.health().await.expect("healthz succeeds");
    assert_eq!(health.status, "ok");

    assert!(matches!(
        unauth.list_nodes().await,
        Err(ClientError::Unauthorized)
    ));

    let hb = HeartbeatData {
        asset_id: "Lab-Node-01".to_owned(),
        r#type: "server".to_owned(),
        name: "nas01".to_owned(),
        source: "agent".to_owned(),
        platform: "linux".to_owned(),
        capabilities: vec!["terminal".to_owned(), "files".to_owned()],
        ..HeartbeatData::default()
    };

    let ack = authed
        .post_heartbeat("agent-token-test", &hb)
        .await
        .expect("heartbeat accepted");
    assert_eq!(ack.asset_id, "lab-node-01");
    assert!(ack.accepted);

    let nodes = authed.list_nodes().await.expect("list nodes");
    assert_eq!(nodes.len(), 1);
    assert_eq!(nodes[0].name, "nas01");
    assert_eq!(nodes[0].capabilities, vec!["terminal", "files"]);

    // Verify the synchronous mobile FFI client reads the exact same Hub state.
    let base_url = hub.base_url();
    let mobile_nodes = tokio::task::spawn_blocking(move || {
        let mobile = MobileHubClient::new(base_url, Some("api-token-test".to_owned())).unwrap();
        mobile.list_nodes().unwrap()
    })
    .await
    .expect("mobile ffi join");
    assert_eq!(mobile_nodes.len(), 1);
    assert_eq!(mobile_nodes[0].asset_id, "lab-node-01");

    // Revoked agent token must fail on the very next heartbeat.
    hub.state.revoke_agent_token("agent-token-test");
    assert!(matches!(
        authed.post_heartbeat("agent-token-test", &hb).await,
        Err(ClientError::Unauthorized)
    ));
}
