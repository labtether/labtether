use std::sync::{Arc, RwLock};
use std::time::Duration;

use labtether_hub_core::alerting::{
    AlertRule, AlertSilence, AlertingEngine, Comparator, MetricSample, Severity,
};
use labtether_hub_core::groups::{GroupManager, GroupProfile, MaintenanceWindow};
use labtether_hub_db::{HubStore, MemoryStore, StoredAlert, StoredAsset};
use tokio::sync::broadcast::error::TryRecvError;
use tokio::sync::watch;

use super::{AlertEvaluatorConfig, AlertEvaluatorDaemon};
use crate::ws_broker::{HubEvent, RealtimeEventBus};

async fn seed(store: &MemoryStore, id: &str, name: &str, status: &str, last_seen_unix: i64) {
    let item = StoredAsset {
        asset_id: id.to_owned(),
        name: name.to_owned(),
        status: status.to_owned(),
        platform: "linux".to_owned(),
        capabilities: vec!["metrics".to_owned()],
        last_seen_unix,
        ..StoredAsset::default()
    };
    store.upsert_asset(item).await.unwrap();
}

fn rule(id: &str, name: &str, metric: &str, threshold: f64, for_secs: u64) -> AlertRule {
    AlertRule {
        id: id.to_owned(),
        name: name.to_owned(),
        metric: metric.to_owned(),
        comparator: Comparator::Gt,
        threshold,
        for_secs,
        severity: Severity::Warning,
        scope_asset_id: None,
        enabled: true,
        created_unix: 1_000,
        updated_unix: 1_000,
    }
}

async fn eval_one(
    daemon: &AlertEvaluatorDaemon,
    metric: &str,
    value: f64,
    ts: i64,
) -> super::EvaluationCycleReport {
    let sample = MetricSample {
        asset_id: "node-01".to_owned(),
        metric: metric.to_owned(),
        value,
        timestamp_unix: ts,
    };
    daemon.evaluate_once(&[sample], ts).await.unwrap()
}

fn check_alert(
    rx: &mut tokio::sync::broadcast::Receiver<HubEvent>,
    id: &str,
    active: bool,
    ack: bool,
    needle: &str,
) {
    let ev = rx.try_recv().unwrap();
    let HubEvent::AlertChanged {
        asset_id,
        active: a,
        acknowledged,
        summary,
    } = ev
    else {
        panic!("unexpected event: {ev:?}");
    };
    assert_eq!((asset_id.as_str(), a, acknowledged), (id, active, ack));
    assert!(summary.contains(needle), "unexpected summary: {summary}");
}

struct Env {
    daemon: AlertEvaluatorDaemon,
    store: Arc<MemoryStore>,
    alerting: Arc<RwLock<AlertingEngine>>,
    groups: Arc<RwLock<GroupManager>>,
    rx: tokio::sync::broadcast::Receiver<HubEvent>,
}

fn setup(timeout_secs: i64) -> Env {
    let store = Arc::new(MemoryStore::new());
    let alerting = Arc::new(RwLock::new(AlertingEngine::new()));
    let groups = Arc::new(RwLock::new(GroupManager::new()));
    let events = RealtimeEventBus::default();
    let cfg = AlertEvaluatorConfig {
        eval_interval: Duration::from_millis(20),
        heartbeat_timeout_secs: timeout_secs,
    };
    let rx = events.subscribe();
    let daemon = AlertEvaluatorDaemon::new(
        cfg,
        store.clone(),
        Arc::clone(&alerting),
        Arc::clone(&groups),
        events,
    );
    Env {
        daemon,
        store,
        alerting,
        groups,
        rx,
    }
}

/// Risk: stale hosts stay online without opening alerts or notifying subscribers,
/// or lose an existing acknowledgement when moving from degraded to offline.
#[tokio::test]
async fn stale_heartbeat_marks_offline_opens_alert_and_broadcasts() {
    let mut env = setup(90);
    seed(&env.store, "node-01", "nas01", "online", 900).await;
    seed(&env.store, "node-02", "pve01", "degraded", 900).await;
    seed(&env.store, "node-03", "db01", "online", 950).await;
    let degraded = StoredAlert {
        asset_id: "node-02".to_owned(),
        asset_name: "pve01".to_owned(),
        summary: "pve01 reported status degraded".to_owned(),
        active: true,
        acknowledged: true,
        updated_unix: 905,
        ..StoredAlert::default()
    };
    env.store.upsert_alert(degraded).await.unwrap();

    let r = env.daemon.evaluate_once(&[], 1_000).await.unwrap();
    assert_eq!((r.checked_assets, r.marked_offline), (3, 2));
    assert_eq!(
        (r.metric_notifications, r.suppressed_by_maintenance),
        (0, 0)
    );

    let assets = env.store.list_assets().await.unwrap();
    assert_eq!(
        (assets[0].status.as_str(), assets[0].last_seen_unix),
        ("offline", 900)
    );
    assert_eq!(
        (assets[1].status.as_str(), assets[2].status.as_str()),
        ("offline", "online")
    );

    let a1 = env.store.get_alert("node-01").await.unwrap().unwrap();
    let a2 = env.store.get_alert("node-02").await.unwrap().unwrap();
    assert!(a1.active && !a1.acknowledged && a2.active && a2.acknowledged);

    check_alert(
        &mut env.rx,
        "node-01",
        true,
        false,
        "Offline, no heartbeat for 2 minutes",
    );
    check_alert(
        &mut env.rx,
        "node-02",
        true,
        true,
        "Offline, no heartbeat for 2 minutes",
    );
    assert!(matches!(env.rx.try_recv(), Err(TryRecvError::Empty)));
    let r2 = env.daemon.evaluate_once(&[], 1_020).await.unwrap();
    assert_eq!(r2.marked_offline, 0);
}

/// Risk: after the Hub was off for a while, its first sweep reports every device as offline,
/// before the agents could connect again.
#[tokio::test]
async fn a_hub_that_was_off_gives_the_agents_time_to_come_back() {
    let mut env = setup(90);
    seed(&env.store, "node-01", "nas01", "online", 100).await;
    env.daemon.listening_since_unix = 1_000;

    let first = env.daemon.evaluate_once(&[], 1_000).await.unwrap();
    assert_eq!(first.marked_offline, 0);
    assert!(matches!(env.rx.try_recv(), Err(TryRecvError::Empty)));

    let later = env.daemon.evaluate_once(&[], 1_091).await.unwrap();
    assert_eq!(later.marked_offline, 1);
    check_alert(&mut env.rx, "node-01", true, false, "Offline, no heartbeat");
}

/// Risk: a device that was never online gets an alert with an invented duration.
#[tokio::test]
async fn a_device_that_was_never_online_gets_no_duration() {
    let mut env = setup(90);
    seed(&env.store, "proxmox:pve:node:pve02", "pve02", "offline", 0).await;
    env.daemon.evaluate_once(&[], 1_000).await.unwrap();
    let id = "proxmox:pve:node:pve02";
    check_alert(&mut env.rx, id, true, false, "Offline");
    let alert = env.store.get_alert(id).await.unwrap().unwrap();
    assert_eq!(alert.summary, "Offline");
}

/// Risk: active maintenance windows fail to suppress offline and metric alerts,
/// or continue suppressing after the window ends.
#[tokio::test]
async fn maintenance_window_suppresses_stale_and_metric_alerts() {
    let mut env = setup(90);
    seed(&env.store, "node-01", "nas01", "online", 900).await;

    {
        let mgr = env.groups.read().unwrap();
        let profile = GroupProfile::default();
        mgr.create_group("g1", "Storage", "Maintenance", profile, 1_000)
            .unwrap();
        mgr.add_member("g1", "node-01").unwrap();
        mgr.create_maintenance_window(MaintenanceWindow {
            id: "mw-1".to_owned(),
            group_id: "g1".to_owned(),
            reason: "kernel patch".to_owned(),
            starts_unix: 1_000,
            ends_unix: 2_000,
            suppress_alerts: true,
            block_power_actions: true,
            created_by: "admin".to_owned(),
            cancelled: false,
        })
        .unwrap();
    }

    {
        let mut eng = env.alerting.write().unwrap();
        eng.create_rule(rule("cpu-hot", "High CPU", "cpu_percent", 80.0, 0))
            .unwrap();
        eng.create_rule(rule("mem-hot", "High Memory", "mem_percent", 80.0, 0))
            .unwrap();
    }

    let inside = eval_one(&env.daemon, "cpu_percent", 95.0, 1_100).await;
    assert_eq!((inside.marked_offline, inside.metric_notifications), (1, 0));
    assert_eq!(inside.suppressed_by_maintenance, 2);
    assert_eq!(env.store.list_assets().await.unwrap()[0].status, "offline");
    assert!(env.store.get_alert("node-01").await.unwrap().is_none());
    assert!(matches!(env.rx.try_recv(), Err(TryRecvError::Empty)));

    let after = eval_one(&env.daemon, "mem_percent", 92.0, 2_000).await;
    assert_eq!(
        (after.metric_notifications, after.suppressed_by_maintenance),
        (1, 0)
    );
    // The device is still down when the window ends, so its alert opens now.
    check_alert(&mut env.rx, "node-01", true, false, "Offline");
    check_alert(&mut env.rx, "node-01", true, false, "High Memory");
}

/// Risk: an alert stays open for ever after the device is back, or a silence on the
/// device does not cover its offline alert.
#[tokio::test]
async fn recovery_closes_the_alert_and_a_silence_holds_it_back() {
    let mut env = setup(90);
    seed(&env.store, "node-01", "nas01", "online", 900).await;
    env.daemon.evaluate_once(&[], 1_000).await.unwrap();
    check_alert(&mut env.rx, "node-01", true, false, "Offline");
    env.daemon.evaluate_once(&[], 1_015).await.unwrap();
    assert!(matches!(env.rx.try_recv(), Err(TryRecvError::Empty)));

    seed(&env.store, "node-01", "nas01", "online", 1_020).await;
    env.daemon.evaluate_once(&[], 1_030).await.unwrap();
    check_alert(&mut env.rx, "node-01", false, false, "Offline");
    let closed = env.store.get_alert("node-01").await.unwrap().unwrap();
    assert_eq!(
        (closed.started_unix, closed.resolved_unix),
        (Some(1_000), Some(1_030))
    );

    let silence = AlertSilence {
        id: "s1".to_owned(),
        asset_id: Some("node-01".to_owned()),
        rule_id: None,
        reason: String::new(),
        starts_unix: 1_100,
        ends_unix: 1_300,
        created_by: "demo".to_owned(),
        cancelled: false,
    };
    env.alerting
        .write()
        .unwrap()
        .create_silence(silence)
        .unwrap();
    env.daemon.evaluate_once(&[], 1_200).await.unwrap();
    assert_eq!(env.store.list_assets().await.unwrap()[0].status, "offline");
    assert!(matches!(env.rx.try_recv(), Err(TryRecvError::Empty)));
    env.daemon.evaluate_once(&[], 1_300).await.unwrap();
    check_alert(&mut env.rx, "node-01", true, false, "Offline");
}

/// Risk: transient spikes fire before `for_secs`, sustained breaches emit duplicate
/// events, or recovery fails to broadcast alert resolution.
#[tokio::test]
async fn sustained_metric_rule_fires_once_and_broadcasts_resolution() {
    let mut env = setup(90);
    let r = rule("cpu-high", "High CPU", "cpu_percent", 85.0, 60);
    env.alerting.write().unwrap().create_rule(r).unwrap();
    seed(&env.store, "node-01", "nas01", "online", 1_060).await;

    for (val, ts) in [(91.0, 1_000), (92.0, 1_059)] {
        assert_eq!(
            eval_one(&env.daemon, "cpu_percent", val, ts)
                .await
                .metric_notifications,
            0
        );
    }
    assert!(matches!(env.rx.try_recv(), Err(TryRecvError::Empty)));

    assert_eq!(
        eval_one(&env.daemon, "cpu_percent", 93.0, 1_060)
            .await
            .metric_notifications,
        1
    );
    check_alert(&mut env.rx, "node-01", true, false, "High CPU");

    assert_eq!(
        eval_one(&env.daemon, "cpu_percent", 95.0, 1_090)
            .await
            .metric_notifications,
        0
    );
    assert!(matches!(env.rx.try_recv(), Err(TryRecvError::Empty)));

    assert_eq!(
        eval_one(&env.daemon, "cpu_percent", 40.0, 1_120)
            .await
            .metric_notifications,
        1
    );
    check_alert(&mut env.rx, "node-01", false, false, "cleared");
}

/// Risk: background evaluator loop fails to sweep stale hosts or hangs on shutdown.
#[tokio::test]
async fn spawn_runs_periodic_sweep_and_exits_on_shutdown() {
    let mut env = setup(30);
    // Already offline, because a sweep waits before it calls a silent device offline.
    seed(&env.store, "node-01", "nas01", "offline", 1).await;

    let (tx, shutdown) = watch::channel(false);
    let handle = env.daemon.spawn(shutdown);
    let event = tokio::time::timeout(Duration::from_secs(2), env.rx.recv())
        .await
        .expect("sweep timeout")
        .expect("bus closed");
    assert!(matches!(
        event,
        HubEvent::AlertChanged { asset_id, active: true, .. } if asset_id == "node-01"
    ));

    tx.send(true).unwrap();
    tokio::time::timeout(Duration::from_secs(2), handle)
        .await
        .expect("shutdown timeout")
        .expect("daemon panicked");
}
