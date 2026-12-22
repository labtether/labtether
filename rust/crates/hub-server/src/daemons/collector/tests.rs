//! Loopback integration tests for `CollectorSupervisor`.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::get;
use axum::{Json, Router};
use labtether_connector_integrations::{HomeAssistantConfig, ProbeConfig};
use labtether_connector_proxmox::ProxmoxConfig;
use labtether_hub_core::telemetry::{TelemetryStore, TelemetryWindow};
use labtether_hub_db::{HubStore, MemoryStore};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::sync::{Barrier, watch};

use super::poll::sanitize_error;
use super::{CollectorSupervisor, ConnectorTarget, DEFAULT_MAX_CONCURRENCY};

#[derive(Clone)]
struct ConcurrencyGate {
    arrived: Arc<AtomicUsize>,
    active: Arc<AtomicUsize>,
    peak: Arc<AtomicUsize>,
    barrier: Arc<Barrier>,
}

struct ActiveGuard(Arc<AtomicUsize>);

impl Drop for ActiveGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

async fn serve_fixture(app: Router) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    format!("http://{addr}")
}

fn probe_target(id: &str, url: String) -> ConnectorTarget {
    let config = ProbeConfig {
        allow_private: true,
        timeout: Duration::from_secs(2),
        ..ProbeConfig::default()
    };
    ConnectorTarget::WebService {
        id: id.to_owned(),
        name: id.to_owned(),
        url,
        config,
    }
}

/// Risk: leaking connector tokens, API keys, or CA PEMs via Debug output or errors.
#[test]
fn debug_and_errors_redact_secrets() {
    let targets = [
        ConnectorTarget::Proxmox {
            id: "pve01".to_owned(),
            name: "pve01".to_owned(),
            config: ProxmoxConfig {
                base_url: "https://pve01.example:8006".to_owned(),
                token_id: "monitor@pam!hub".to_owned(),
                token_secret: "secret-pve".to_owned(),
                ca_pem: Some("PEM-PVE".to_owned()),
                strict_pq: false,
            },
        },
        ConnectorTarget::Portainer {
            id: "port01".to_owned(),
            name: "port01".to_owned(),
            base_url: "https://docker01.example:9443".to_owned(),
            api_key: "secret-port".to_owned(),
            ca_pem: Some("PEM-PORT".to_owned()),
            strict_pq: false,
        },
        ConnectorTarget::TrueNas {
            id: "nas01".to_owned(),
            name: "nas01".to_owned(),
            base_url: "https://nas01.example".to_owned(),
            api_key: "secret-tn".to_owned(),
            ca_pem: Some("PEM-TN".to_owned()),
            strict_pq: false,
        },
        ConnectorTarget::Pbs {
            id: "pbs01".to_owned(),
            name: "pbs01".to_owned(),
            base_url: "https://pbs01.example:8007".to_owned(),
            token_id: "secret-pbs-id".to_owned(),
            token_secret: "secret-pbs-tok".to_owned(),
            ca_pem: Some("PEM-PBS".to_owned()),
            strict_pq: false,
        },
        ConnectorTarget::HomeAssistant {
            id: "ha01".to_owned(),
            name: "ha01".to_owned(),
            config: HomeAssistantConfig::new("https://ha01.example", "secret-ha"),
        },
    ];
    for target in targets {
        let rendered = format!("{target:?}");
        assert!(rendered.contains("[REDACTED]"), "{rendered}");
        for secret in [
            "secret-pve",
            "secret-port",
            "secret-tn",
            "secret-pbs-id",
            "secret-pbs-tok",
            "secret-ha",
            "PEM-PVE",
            "PEM-PORT",
            "PEM-TN",
            "PEM-PBS",
        ] {
            assert!(!rendered.contains(secret), "{secret} leaked in {rendered}");
        }
    }
    assert_eq!(
        sanitize_error("auth failed for secret-tn\0extra", &["secret-tn"]),
        "auth failed for [REDACTED] extra"
    );
}

/// Risk: a failing connector must not abort polling or block asset upserts from healthy hosts.
#[tokio::test]
async fn poll_once_upserts_assets_and_isolates_failures() {
    let app = Router::new()
        .route(
            "/api2/json/nodes",
            get(|| async {
                Json(json!({"data": [{"node": "pve01", "status": "online", "cpu": 0.25}]}))
            }),
        )
        .route(
            "/containers/json",
            get(|| async {
                Json(json!([
                    {"Id": "0123456789abcdef", "State": "running"},
                    {"Id": "fedcba9876543210", "State": "exited"}
                ]))
            }),
        )
        .route(
            "/api/v2.0/system/info",
            get(|| async {
                Json(json!({"hostname": "nas01", "version": "TrueNAS-24.10", "uptime_seconds": 3600.0}))
            }),
        )
        .route(
            "/api/",
            get(|| async { Json(json!({"message": "API running."})) }),
        )
        .route("/health", get(|| async { (StatusCode::OK, "ok") }))
        .route(
            "/fail",
            get(|| async { (StatusCode::INTERNAL_SERVER_ERROR, "down") }),
        );
    let base_url = serve_fixture(app).await;
    let store = Arc::new(MemoryStore::new());
    let telemetry = Arc::new(RwLock::new(TelemetryStore::new(64)));
    let supervisor = CollectorSupervisor::new(store.clone(), Arc::clone(&telemetry))
        .with_timeout(Duration::from_secs(2));
    for target in [
        ConnectorTarget::Proxmox {
            id: "pve01".to_owned(),
            name: "pve01".to_owned(),
            config: ProxmoxConfig {
                base_url: base_url.clone(),
                token_id: "monitor@pam!hub".to_owned(),
                token_secret: "pve-secret".to_owned(),
                ca_pem: None,
                strict_pq: false,
            },
        },
        ConnectorTarget::Docker {
            id: "docker01".to_owned(),
            name: "docker01".to_owned(),
            base_url: base_url.clone(),
            ca_pem: None,
            identity: None,
            strict_pq: false,
        },
        ConnectorTarget::TrueNas {
            id: "nas01".to_owned(),
            name: "nas01".to_owned(),
            base_url: base_url.clone(),
            api_key: "tn-secret".to_owned(),
            ca_pem: None,
            strict_pq: false,
        },
        ConnectorTarget::HomeAssistant {
            id: "ha01".to_owned(),
            name: "ha01".to_owned(),
            config: HomeAssistantConfig::new(&base_url, "ha-secret"),
        },
        probe_target("svc-ok", format!("{base_url}/health")),
        probe_target("svc-fail", format!("{base_url}/fail")),
    ] {
        supervisor.register_target(target).expect("register");
    }

    let now = 1_700_000_100;
    let statuses = supervisor.poll_once(now).await;
    assert_eq!(statuses.len(), 6);
    assert_eq!(supervisor.list_statuses(), statuses);
    for status in &statuses {
        if status.id == "svc-fail" {
            assert!(!status.ok);
            assert!(status.last_error.as_deref().unwrap_or("").contains("500"));
            assert_eq!(status.discovered_assets, 0);
        } else {
            assert!(status.ok, "unexpected failure: {status:?}");
        }
    }

    let asset_ids: Vec<String> = store
        .list_assets()
        .await
        .expect("list assets")
        .into_iter()
        .map(|asset| asset.asset_id)
        .collect();
    for expected in [
        "docker:docker01",
        "homeassistant:ha01",
        "proxmox:pve01:node:pve01",
        "truenas:nas01",
    ] {
        assert!(asset_ids.contains(&expected.to_owned()), "{asset_ids:?}");
    }
    let up_points = telemetry.read().expect("read").query_points(
        "connector:svc-ok",
        "connector.up",
        TelemetryWindow::OneHour,
        now,
    );
    assert_eq!(up_points.len(), 1);
    assert_eq!(up_points[0].value, 1.0);
    let fail_stats = supervisor
        .synthetics()
        .read()
        .expect("read")
        .stats("svc-fail", None)
        .expect("stats")
        .expect("present");
    assert_eq!(fail_stats.ok_count, 0);
}

/// Risk: sequential polling stalls fleets, while unbounded polling floods hosts.
#[tokio::test]
async fn poll_once_runs_in_parallel_capped_at_four() {
    let gate = ConcurrencyGate {
        arrived: Arc::new(AtomicUsize::new(0)),
        active: Arc::new(AtomicUsize::new(0)),
        peak: Arc::new(AtomicUsize::new(0)),
        barrier: Arc::new(Barrier::new(DEFAULT_MAX_CONCURRENCY)),
    };
    let app = Router::new()
        .route(
            "/probe",
            get(|State(st): State<ConcurrencyGate>| async move {
                let current = st.active.fetch_add(1, Ordering::SeqCst) + 1;
                let _guard = ActiveGuard(Arc::clone(&st.active));
                st.peak.fetch_max(current, Ordering::SeqCst);
                if st.arrived.fetch_add(1, Ordering::SeqCst) < DEFAULT_MAX_CONCURRENCY {
                    st.barrier.wait().await;
                }
                Json(Value::String("ok".to_owned()))
            }),
        )
        .with_state(gate.clone());
    let base_url = serve_fixture(app).await;
    let supervisor = CollectorSupervisor::new(
        Arc::new(MemoryStore::new()),
        Arc::new(RwLock::new(TelemetryStore::new(16))),
    )
    .with_timeout(Duration::from_secs(2));
    for idx in 0..6 {
        supervisor
            .register_target(probe_target(
                &format!("svc-{idx}"),
                format!("{base_url}/probe"),
            ))
            .expect("register");
    }
    let statuses = supervisor.poll_once(1_700_000_200).await;
    assert_eq!(statuses.len(), 6);
    assert!(statuses.iter().all(|s| s.ok));
    assert_eq!(gate.peak.load(Ordering::SeqCst), DEFAULT_MAX_CONCURRENCY);
}

/// Risk: background collector task ignoring shutdown leaks sockets and timers on stop.
#[tokio::test]
async fn spawn_stops_cleanly_on_shutdown() {
    let base_url = serve_fixture(Router::new().route("/ok", get(|| async { "ok" }))).await;
    let supervisor = CollectorSupervisor::new(
        Arc::new(MemoryStore::new()),
        Arc::new(RwLock::new(TelemetryStore::new(16))),
    );
    supervisor
        .register_target(probe_target("svc-loop", format!("{base_url}/ok")))
        .expect("register");
    let (tx, rx) = watch::channel(false);
    let handle = supervisor.clone().spawn(Duration::from_secs(60), rx);
    tokio::time::timeout(Duration::from_secs(2), async {
        while supervisor.list_statuses().is_empty() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("initial poll");
    tx.send(true).expect("shutdown");
    tokio::time::timeout(Duration::from_secs(2), handle)
        .await
        .expect("join timeout")
        .expect("task join");
}
