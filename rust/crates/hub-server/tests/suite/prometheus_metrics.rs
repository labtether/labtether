//! Prometheus exposition endpoint (`GET /metrics`): auth scope enforcement, valid 0.0.4 text
//! formatting, label escaping, fleet/alert/connector/Docker metrics, and secret redaction.

use std::collections::BTreeMap;

use http::header::{AUTHORIZATION, CACHE_CONTROL, CONTENT_TYPE};
use http::{Method, Request, StatusCode};
use labtether_hub_core::alerting::{AlertRule, Comparator, Severity};
use labtether_hub_server::TestHub;
use labtether_protocol::HeartbeatData;
use serde_json::json;

use crate::fake_docker::FakeDocker;
use crate::http_calls::call;

const HUB_TOKEN: &str = "hub-api-token";
const SHARED: &str = "shared-agent-token";

async fn scrape(
    hub: &TestHub,
    token: Option<&str>,
) -> (StatusCode, Option<String>, Option<String>, String) {
    let url = format!("{}/metrics", hub.base_url());
    let mut req = Request::builder().method(Method::GET).uri(&url);
    if let Some(token) = token {
        req = req.header(AUTHORIZATION, format!("Bearer {token}"));
    }
    let req = req.body(String::new()).expect("request");
    let client = hyper_util::client::legacy::Client::builder(hyper_util::rt::TokioExecutor::new())
        .build_http::<String>();
    let resp = client.request(req).await.expect("send /metrics");
    let status = resp.status();
    let content_type = resp
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let cache_control = resp
        .headers()
        .get(CACHE_CONTROL)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let body_bytes = http_body_util::BodyExt::collect(resp.into_body())
        .await
        .expect("collect")
        .to_bytes();
    (
        status,
        content_type,
        cache_control,
        String::from_utf8_lossy(&body_bytes).into_owned(),
    )
}

/// Risk: `/metrics` exposes homelab hostnames unauthenticated, breaks Prometheus text syntax on
/// special characters, or omits core fleet/alert/connector metrics expected by Grafana dashboards.
#[tokio::test]
async fn prometheus_metrics_enforces_scope_escapes_labels_and_exports_fleet_data() {
    let docker = FakeDocker::start(false).await;
    let hub = TestHub::start(HUB_TOKEN, SHARED).await;

    // Unauthenticated scrape is rejected.
    let (status, ..) = scrape(&hub, None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // Key without `hub:read` is refused.
    let (_, bad_key) = call(
        &hub,
        HUB_TOKEN,
        Method::POST,
        "/api/v2/api-keys",
        Some(json!({"name": "alerts-only", "role": "viewer", "scopes": ["alerts:read"]})),
    )
    .await;
    let bad_secret = bad_key["secret"].as_str().expect("secret");
    let (status, ..) = scrape(&hub, Some(bad_secret)).await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // Read-only key with `hub:read` succeeds.
    let (_, prom_key) = call(
        &hub,
        HUB_TOKEN,
        Method::POST,
        "/api/v2/api-keys",
        Some(json!({"name": "prometheus", "role": "viewer", "scopes": ["hub:read"]})),
    )
    .await;
    let prom_secret = prom_key["secret"].as_str().expect("secret");

    // Register a Docker host so CollectorSupervisor polls it and records Docker metrics.
    let (status, _) = call(
        &hub,
        HUB_TOKEN,
        Method::POST,
        "/api/v2/connectors/docker",
        Some(json!({"name": "Docker 01", "address": docker.address()})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);

    // Seed a device with special characters in its name, fresh metrics, and an alert rule.
    let beat = HeartbeatData {
        asset_id: "node-1".to_owned(),
        name: "rack \"a\"\\1\nbox".to_owned(),
        status: "online".to_owned(),
        platform: "linux".to_owned(),
        metadata: BTreeMap::from([
            ("cpu_percent".to_owned(), "42.5".to_owned()),
            ("memory_percent".to_owned(), "61.0".to_owned()),
            ("disk_percent".to_owned(), "73.2".to_owned()),
            ("net_rx_bytes_per_sec".to_owned(), "12000".to_owned()),
            ("net_tx_bytes_per_sec".to_owned(), "8000".to_owned()),
            ("temperature_celsius".to_owned(), "48.5".to_owned()),
        ]),
        ..HeartbeatData::default()
    };
    hub.state
        .engine()
        .accept_heartbeat(&beat)
        .await
        .expect("heartbeat");

    hub.state
        .alerting()
        .write()
        .unwrap()
        .create_rule(AlertRule {
            id: "r1".to_owned(),
            name: "High CPU".to_owned(),
            metric: "cpu_percent".to_owned(),
            comparator: Comparator::Gt,
            threshold: 90.0,
            for_secs: 0,
            severity: Severity::Warning,
            scope_asset_id: None,
            enabled: true,
            created_unix: 1,
            updated_unix: 1,
        })
        .expect("rule");

    let (status, content_type, cache_control, body) = scrape(&hub, Some(prom_secret)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        content_type.as_deref(),
        Some("text/plain; version=0.0.4; charset=utf-8")
    );
    assert_eq!(cache_control.as_deref(), Some("no-store"));

    for expected in [
        "# TYPE labtether_hub_info gauge",
        "labtether_hub_uptime_seconds ",
        "labtether_assets_total{status=\"online\"} 2",
        "labtether_agent_connected{asset_id=\"node-1\",asset_name=\"rack \\\"a\\\"\\\\1\\nbox\",platform=\"linux\"} 1",
        "labtether_asset_cpu_percent{asset_id=\"node-1\",asset_name=\"rack \\\"a\\\"\\\\1\\nbox\"} 42.5",
        "labtether_asset_memory_percent{asset_id=\"node-1\",asset_name=\"rack \\\"a\\\"\\\\1\\nbox\"} 61",
        "labtether_asset_disk_percent{asset_id=\"node-1\",asset_name=\"rack \\\"a\\\"\\\\1\\nbox\"} 73.2",
        "labtether_alerts_firing 0",
        "labtether_alerts_rules 1",
        "labtether_site_reliability_score{site_name=\"default\"} 100",
        "labtether_connector_up{connector_id=\"docker-01\",connector_name=\"Docker 01\",kind=\"docker\"} 1",
        "labtether_docker_containers_total{docker_host=\"Docker 01\"} 2",
        "labtether_docker_containers_running{docker_host=\"Docker 01\"} 2",
    ] {
        assert!(body.contains(expected), "missing `{expected}` in:\n{body}");
    }
    assert!(!body.contains(HUB_TOKEN));
    assert!(!body.contains(prom_secret));
}
