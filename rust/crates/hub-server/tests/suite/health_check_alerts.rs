//! Failing health checks raise alerts and notifications, respect silences, and resolve on recovery.

use std::time::Duration;

use axum::extract::State;
use axum::routing::post;
use axum::{Json, Router};
use http::{Method, StatusCode};
use labtether_hub_db::unix_now;
use labtether_hub_server::TestHub;
use labtether_hub_server::daemons::health_checks::run_due;
use labtether_hub_server::routes_v2_compat::check_alert_id;
use labtether_hub_server::ws_broker::HubEvent;
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::sync::broadcast::error::TryRecvError;
use tokio::sync::{mpsc, watch};
use tokio::time::timeout;

use crate::http_calls::call;

const HUB_TOKEN: &str = "hub-api-token";

async fn webhook_receiver() -> (String, mpsc::UnboundedReceiver<Value>) {
    async fn capture(State(tx): State<mpsc::UnboundedSender<Value>>, Json(body): Json<Value>) {
        let _ = tx.send(body);
    }
    let (tx, rx) = mpsc::unbounded_channel();
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let url = format!("http://{}/hook", listener.local_addr().expect("addr"));
    let app = Router::new().route("/hook", post(capture)).with_state(tx);
    tokio::spawn(async move { axum::serve(listener, app).await });
    (url, rx)
}

/// Risk: a failed health check never raises an alert or notification, spams alerts on every
/// check tick, ignores silences, or stays open after recovery.
#[tokio::test]
async fn failed_health_check_raises_alert_respects_silence_and_resolves() {
    let hub = TestHub::start(HUB_TOKEN, "agent-token").await;
    let (_stop, shutdown) = watch::channel(false);
    let _workers = hub.state.spawn_workers(shutdown);
    let mut events = hub.state.events().subscribe();

    let (hook_url, mut hook_rx) = webhook_receiver().await;
    let (status, _) = call(
        &hub,
        HUB_TOKEN,
        Method::POST,
        "/api/v2/webhooks",
        Some(json!({
            "name": "Alerts",
            "url": hook_url,
            "events": ["alert.*"]
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);

    // Pick two free ports that are currently closed (nothing listening).
    let closed_main = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let main_addr = closed_main.local_addr().expect("addr");
    drop(closed_main);

    let closed_silenced = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let silenced_addr = closed_silenced.local_addr().expect("addr");
    drop(closed_silenced);

    let add_check = async |name: &str, target: String| {
        let body = json!({
            "id": "",
            "name": name,
            "check_type": "tcp",
            "target": target,
            "interval_seconds": 60,
            "enabled": true
        });
        let (status, created) = call(
            &hub,
            HUB_TOKEN,
            Method::POST,
            "/api/v2/synthetic-checks",
            Some(body),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        created["id"].as_str().expect("check id").to_owned()
    };

    let main_id = add_check("Router SSH", main_addr.to_string()).await;
    let silenced_id = add_check("Silenced App", silenced_addr.to_string()).await;
    let main_alert_id = check_alert_id(&main_id);
    let silenced_alert_id = check_alert_id(&silenced_id);

    // Silence the second health check across the test window.
    let now = unix_now();
    let silence = json!({
        "asset_id": silenced_alert_id,
        "reason": "maintenance",
        "starts_unix": now - 60,
        "ends_unix": now + 3600
    });
    let (status, answer) = call(
        &hub,
        HUB_TOKEN,
        Method::POST,
        "/api/v2/alerts/silences",
        Some(silence),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{answer}");

    // Tick 1: first failure does not open an alert yet (consecutive failure threshold = 2).
    let t0 = now;
    run_due(hub.state.v2_compat(), t0).await;
    assert!(matches!(events.try_recv(), Err(TryRecvError::Empty)));
    let (_, alerts) = call(&hub, HUB_TOKEN, Method::GET, "/api/v2/alerts", None).await;
    assert_eq!(alerts, json!([]));

    // Tick 2: second consecutive failure opens the alert for Router SSH, while Silenced App stays suppressed.
    run_due(hub.state.v2_compat(), t0 + 120).await;
    let ev = events.try_recv().expect("alert opened event");
    match ev {
        HubEvent::AlertChanged {
            asset_id,
            active,
            acknowledged,
            summary,
        } => {
            assert_eq!(asset_id, main_alert_id);
            assert!(active);
            assert!(!acknowledged);
            assert!(summary.starts_with("Health check failed"), "{summary}");
        }
        other => panic!("unexpected event: {other:?}"),
    }
    assert!(matches!(events.try_recv(), Err(TryRecvError::Empty)));

    let (_, alerts) = call(&hub, HUB_TOKEN, Method::GET, "/api/v2/alerts", None).await;
    let alerts = alerts.as_array().expect("alerts");
    assert_eq!(alerts.len(), 1, "{alerts:?}");
    assert_eq!(alerts[0]["asset_id"], main_alert_id);
    assert_eq!(alerts[0]["asset_name"], "Router SSH");
    assert_eq!(alerts[0]["kind"], "health_check");
    assert_eq!(alerts[0]["severity"], "critical");
    assert_eq!(alerts[0]["active"], true);

    let opened_hook = timeout(Duration::from_secs(5), hook_rx.recv())
        .await
        .expect("opened webhook in time")
        .expect("hook open");
    assert_eq!(opened_hook["event"], "alert.opened");
    assert_eq!(opened_hook["data"]["asset_id"], main_alert_id);
    assert_eq!(opened_hook["data"]["device"], "Router SSH");

    // Tick 3: staying down emits no duplicate event.
    run_due(hub.state.v2_compat(), t0 + 240).await;
    assert!(matches!(events.try_recv(), Err(TryRecvError::Empty)));

    // Acknowledging a health check alert works via the standard alert ack endpoint.
    let (status, acked) = call(
        &hub,
        HUB_TOKEN,
        Method::POST,
        &format!("/api/v2/alerts/{main_alert_id}/ack"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{acked}");
    assert_eq!(acked["acknowledged"], true);
    match events.try_recv().expect("alert acknowledged event") {
        HubEvent::AlertChanged {
            asset_id,
            active,
            acknowledged,
            ..
        } => {
            assert_eq!(asset_id, main_alert_id);
            assert!(active);
            assert!(acknowledged);
        }
        other => panic!("unexpected event: {other:?}"),
    }

    // Recovery: start listening on the check's address and run again.
    let _recovered = TcpListener::bind(main_addr)
        .await
        .expect("rebind main port");
    run_due(hub.state.v2_compat(), t0 + 360).await;
    let ev = events.try_recv().expect("alert resolved event");
    match ev {
        HubEvent::AlertChanged {
            asset_id, active, ..
        } => {
            assert_eq!(asset_id, main_alert_id);
            assert!(!active);
        }
        other => panic!("unexpected event: {other:?}"),
    }

    let resolved_hook = timeout(Duration::from_secs(5), hook_rx.recv())
        .await
        .expect("resolved webhook in time")
        .expect("hook open");
    assert_eq!(resolved_hook["event"], "alert.resolved");
    assert_eq!(resolved_hook["data"]["asset_id"], main_alert_id);

    // Tick 5: staying up emits no duplicate event.
    run_due(hub.state.v2_compat(), t0 + 480).await;
    assert!(matches!(events.try_recv(), Err(TryRecvError::Empty)));
}
