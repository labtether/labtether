//! Real end-to-end integration test against an in-process Hub server (no HTTP mocks).

use labtether_cli_client::{Client as CliClient, ProxyEnv, Secret};
use labtether_client_core::{
    AlertAckResponse, AlertSummary, ClientError, HubClient, HubHealth, NodeSummary,
};
use labtether_hub_db::{MIGRATIONS, plan_migrations};
use labtether_hub_server::TestHub;
use labtether_mobile_ffi::MobileHubClient;
use labtether_protocol::HeartbeatData;

fn sample_heartbeat(status: &str) -> HeartbeatData {
    HeartbeatData {
        asset_id: "Lab-Node-01".to_owned(),
        r#type: "server".to_owned(),
        name: "nas01".to_owned(),
        source: "agent".to_owned(),
        status: status.to_owned(),
        platform: "linux".to_owned(),
        capabilities: vec!["terminal".to_owned(), "files".to_owned()],
        ..HeartbeatData::default()
    }
}

/// Risk: schema migration, wire, auth, alert lifecycle, or routing regressions between Hub,
/// agent heartbeats, desktop client, CLI HTTP client, and the iOS FFI boundary break core
/// inventory/alert visibility or admit unauthenticated/revoked tokens.
#[tokio::test]
async fn hub_heartbeat_alerts_auth_revocation_and_client_round_trip() {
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
    assert!(matches!(
        unauth.list_alerts().await,
        Err(ClientError::Unauthorized)
    ));
    assert!(matches!(
        unauth.ack_alert("lab-node-01").await,
        Err(ClientError::Unauthorized)
    ));

    let online_hb = sample_heartbeat("");
    let ack = authed
        .post_heartbeat("agent-token-test", &online_hb)
        .await
        .expect("heartbeat accepted");
    assert_eq!(ack.asset_id, "lab-node-01");
    assert!(ack.accepted);

    let nodes = authed.list_nodes().await.expect("list nodes");
    assert_eq!(nodes.len(), 1);
    assert_eq!(nodes[0].name, "nas01");
    assert_eq!(nodes[0].capabilities, vec!["terminal", "files"]);

    // Healthy node must have no alert, and acknowledging a nonexistent alert returns 404.
    assert!(authed.list_alerts().await.expect("list alerts").is_empty());
    assert!(matches!(
        authed.ack_alert("lab-node-01").await,
        Err(ClientError::HttpStatus { status: 404, .. })
    ));

    // Degraded heartbeat opens an active unacknowledged alert.
    let degraded_hb = sample_heartbeat("degraded");
    let degraded_ack = authed
        .post_heartbeat("agent-token-test", &degraded_hb)
        .await
        .expect("degraded heartbeat accepted");
    assert_eq!(degraded_ack.status, "degraded");

    let active_alerts = authed
        .list_alerts()
        .await
        .expect("list alerts after degraded heartbeat");
    assert_eq!(active_alerts.len(), 1);
    assert_eq!(active_alerts[0].asset_id, "lab-node-01");
    assert_eq!(active_alerts[0].asset_name, "nas01");
    assert!(active_alerts[0].active);
    assert!(!active_alerts[0].acknowledged);

    // Acknowledge the active alert over HTTP.
    let ack_resp = authed
        .ack_alert("lab-node-01")
        .await
        .expect("ack alert succeeds");
    assert_eq!(
        ack_resp,
        AlertAckResponse {
            asset_id: "lab-node-01".to_owned(),
            acknowledged: true,
        }
    );

    let acked_alerts = authed
        .list_alerts()
        .await
        .expect("list alerts after acknowledgement");
    assert_eq!(acked_alerts.len(), 1);
    assert!(acked_alerts[0].active);
    assert!(acked_alerts[0].acknowledged);

    // Repeated degraded heartbeat preserves acknowledgement while active.
    authed
        .post_heartbeat("agent-token-test", &degraded_hb)
        .await
        .expect("repeated degraded heartbeat accepted");
    let still_acked = authed
        .list_alerts()
        .await
        .expect("list alerts after repeated degraded heartbeat");
    assert!(still_acked[0].active);
    assert!(still_acked[0].acknowledged);

    // Online heartbeat resolves the active alert cleanly.
    let recovery_hb = sample_heartbeat("online");
    authed
        .post_heartbeat("agent-token-test", &recovery_hb)
        .await
        .expect("recovery heartbeat accepted");
    let resolved_alerts = authed
        .list_alerts()
        .await
        .expect("list alerts after recovery");
    assert_eq!(resolved_alerts.len(), 1);
    assert!(!resolved_alerts[0].active);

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
    let (mobile_nodes, mobile_alerts) = tokio::task::spawn_blocking(move || {
        let mobile = MobileHubClient::new(base_url, Some("api-token-test".to_owned())).unwrap();
        let nodes = mobile.list_nodes().unwrap();
        let alerts = mobile.list_alerts().unwrap();
        (nodes, alerts)
    })
    .await
    .expect("mobile ffi join");
    assert_eq!(mobile_nodes.len(), 1);
    assert_eq!(mobile_nodes[0].asset_id, "lab-node-01");
    assert_eq!(mobile_alerts.len(), 1);
    assert!(!mobile_alerts[0].active);

    // Revoked agent token must fail on the very next heartbeat.
    hub.state.revoke_agent_token("agent-token-test");
    assert!(matches!(
        authed.post_heartbeat("agent-token-test", &online_hb).await,
        Err(ClientError::Unauthorized)
    ));
}

/// Risk: a client that asks often keeps an old list after a change, or a caller whose access
/// ended learns from a `304` that nothing changed.
#[tokio::test]
async fn a_list_is_sent_again_only_when_it_changed() {
    let hub = TestHub::start("api-token-test", "agent-token-test").await;
    let client = HubClient::new(&hub.base_url(), Some("api-token-test".to_owned())).unwrap();
    let read = async |known: Option<&str>| {
        let answer = client.read_if_changed::<Vec<AlertSummary>>("api/v2/alerts", known);
        answer.await.expect("read alerts")
    };
    let (alerts, tag) = read(None).await.expect("first answer has the list");
    assert!(alerts.is_empty());
    let tag = tag.expect("the list carries a tag");
    assert!(read(Some(&tag)).await.is_none());

    client
        .post_heartbeat("agent-token-test", &sample_heartbeat("degraded"))
        .await
        .expect("heartbeat accepted");
    let (alerts, new_tag) = read(Some(&tag)).await.expect("the list changed");
    assert_eq!(alerts.len(), 1);
    let new_tag = new_tag.expect("the list carries a tag");
    assert_ne!(new_tag, tag);

    let stranger = HubClient::new(&hub.base_url(), Some("wrong".to_owned())).unwrap();
    let refused = stranger.read_if_changed::<Vec<AlertSummary>>("api/v2/alerts", Some(&new_tag));
    assert!(matches!(refused.await, Err(ClientError::Unauthorized)));
}
