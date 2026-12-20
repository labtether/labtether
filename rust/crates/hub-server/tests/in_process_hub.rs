//! Real end-to-end integration test against an in-process Hub server (no HTTP mocks).

use labtether_cli_client::{Client as CliClient, ProxyEnv, Secret};
use labtether_client_core::{ClientError, HubClient, HubHealth, NodeSummary};
use labtether_hub_db::{MIGRATIONS, plan_migrations};
use labtether_hub_server::TestHub;
use labtether_mobile_ffi::MobileHubClient;
use labtether_protocol::HeartbeatData;

/// Risk: schema migration, wire, auth, or routing regressions between Hub, agent heartbeats,
/// desktop client, CLI HTTP client, and the iOS FFI boundary break core inventory visibility
/// or admit unauthenticated/revoked tokens.
#[tokio::test]
async fn hub_heartbeat_auth_revocation_and_client_round_trip() {
    let hub = TestHub::start("api-token-test", "agent-token-test").await;

    // Built-in DB migrations must plan cleanly during Hub startup and be idempotent afterwards.
    assert_eq!(hub.state.applied_migrations().len(), MIGRATIONS.len());
    let pending = plan_migrations(MIGRATIONS, hub.state.applied_migrations())
        .expect("re-planning applied hub migrations succeeds");
    assert!(
        pending.is_empty(),
        "no migrations should remain pending after startup"
    );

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

    // Verify the real Rust CLI HTTP client reads /healthz + /api/v2/nodes and sees 401 when unauthed.
    let cli_base_url = hub.base_url();
    let (cli_health, cli_nodes, wrong_token_status, empty_token_status) =
        tokio::task::spawn_blocking(move || {
            let cli_authed = CliClient::new(
                &cli_base_url,
                Secret::new("api-token-test"),
                None,
                ProxyEnv::default(),
            )
            .expect("authed cli client");
            let (health_status, health_body) = cli_authed.fetch("/healthz").expect("cli healthz");
            assert_eq!(health_status, 200);
            let health: HubHealth =
                serde_json::from_slice(&health_body).expect("decode cli healthz");

            let (nodes_status, nodes_body) =
                cli_authed.fetch("/api/v2/nodes").expect("cli list nodes");
            assert_eq!(nodes_status, 200);
            let nodes: Vec<NodeSummary> =
                serde_json::from_slice(&nodes_body).expect("decode cli nodes");

            let cli_wrong = CliClient::new(
                &cli_base_url,
                Secret::new("wrong-api-token"),
                None,
                ProxyEnv::default(),
            )
            .expect("wrong-token cli client");
            let (wrong_status, _) = cli_wrong
                .fetch("/api/v2/nodes")
                .expect("cli wrong-token request");

            let cli_empty =
                CliClient::new(&cli_base_url, Secret::new(""), None, ProxyEnv::default())
                    .expect("empty-token cli client");
            let (empty_status, _) = cli_empty
                .fetch("/api/v2/nodes")
                .expect("cli empty-token request");

            (health, nodes, wrong_status, empty_status)
        })
        .await
        .expect("cli client join");
    assert_eq!(cli_health.status, "ok");
    assert_eq!(cli_nodes.len(), 1);
    assert_eq!(cli_nodes[0].asset_id, "lab-node-01");
    assert_eq!(cli_nodes[0].name, "nas01");
    assert_eq!(cli_nodes[0].capabilities, vec!["terminal", "files"]);
    assert_eq!(wrong_token_status, 401);
    assert_eq!(empty_token_status, 401);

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
