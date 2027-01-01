//! Periodic evaluator for stale agent heartbeats and metric alert rules.

use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, PoisonError, RwLock};
use std::time::Duration;

use labtether_hub_core::HubEngine;
use labtether_hub_core::alerting::{AlertingEngine, MetricSample, NotificationEventKind};
use labtether_hub_core::device_alerts::{
    AlertSuppression, apply_device_status_with, is_alert_status, offline_summary, status_summary,
};
use labtether_hub_core::groups::GroupManager;
use labtether_hub_db::{HubStore, StoredAlert, StoredAsset, unix_now};
use serde::{Deserialize, Serialize};
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tokio::time::{self, MissedTickBehavior};

use crate::ws_broker::{HubEvent, RealtimeEventBus};

/// Default interval between periodic heartbeat and alert evaluation sweeps.
pub const DEFAULT_EVAL_INTERVAL: Duration = Duration::from_secs(15);

/// Default age in seconds after which an online or degraded asset is marked offline.
pub const DEFAULT_HEARTBEAT_TIMEOUT_SECS: i64 = 90;

/// Timing configuration for [`AlertEvaluatorDaemon`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlertEvaluatorConfig {
    pub eval_interval: Duration,
    pub heartbeat_timeout_secs: i64,
}

impl Default for AlertEvaluatorConfig {
    fn default() -> Self {
        Self {
            eval_interval: DEFAULT_EVAL_INTERVAL,
            heartbeat_timeout_secs: DEFAULT_HEARTBEAT_TIMEOUT_SECS,
        }
    }
}

/// Summary counts produced by one [`AlertEvaluatorDaemon::evaluate_once`] sweep.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvaluationCycleReport {
    pub checked_assets: usize,
    pub marked_offline: usize,
    pub metric_notifications: usize,
    pub suppressed_by_maintenance: usize,
}

/// Background evaluator for stale agent heartbeats and stateful metric alert rules.
#[derive(Debug, Clone)]
pub struct AlertEvaluatorDaemon {
    config: AlertEvaluatorConfig,
    store: Arc<dyn HubStore>,
    pub(super) alerting: Arc<RwLock<AlertingEngine>>,
    pub(super) suppression: AlertSuppression,
    pub(super) events: RealtimeEventBus,
    /// Where the measurements of the devices are. Without it only given samples count.
    pub(super) measured_by: Option<Arc<HubEngine>>,
    /// When this Hub began to listen. It could not hear a heartbeat before that, so the silence
    /// of a device counts from here at the earliest.
    listening_since_unix: i64,
}

impl AlertEvaluatorDaemon {
    pub fn new(
        config: AlertEvaluatorConfig,
        store: Arc<dyn HubStore>,
        alerting: Arc<RwLock<AlertingEngine>>,
        groups: Arc<RwLock<GroupManager>>,
        events: RealtimeEventBus,
    ) -> Self {
        Self {
            config,
            store,
            suppression: AlertSuppression::new(groups, Arc::clone(&alerting)),
            alerting,
            events,
            measured_by: None,
            listening_since_unix: 0,
        }
    }

    /// Checks the alert rules against what the devices measured last.
    pub fn with_measurements(mut self, engine: Arc<HubEngine>) -> Self {
        self.measured_by = Some(engine);
        self
    }

    pub fn config(&self) -> &AlertEvaluatorConfig {
        &self.config
    }

    /// Runs one heartbeat staleness sweep and evaluates all supplied metric samples.
    pub async fn evaluate_once(
        &self,
        samples: &[MetricSample],
        now_unix: i64,
    ) -> Result<EvaluationCycleReport, String> {
        if self.config.heartbeat_timeout_secs < 0 {
            return Err("heartbeat_timeout_secs must be non-negative".to_owned());
        }
        let assets = self
            .store
            .list_assets()
            .await
            .map_err(|err| err.to_string())?;
        self.evaluate_assets(assets, samples, now_unix).await
    }

    /// Runs one periodic sweep with a single `list_assets` + `list_alerts` pair regardless
    /// of fleet size.
    async fn evaluate_tick(&self, now_unix: i64) -> Result<EvaluationCycleReport, String> {
        if self.config.heartbeat_timeout_secs < 0 {
            return Err("heartbeat_timeout_secs must be non-negative".to_owned());
        }
        let _not_removed_meanwhile = match &self.measured_by {
            Some(engine) => Some(engine.recording().await),
            None => None,
        };
        let assets = self
            .store
            .list_assets()
            .await
            .map_err(|err| err.to_string())?;
        let samples = self.samples_for(&assets, now_unix);
        self.evaluate_assets(assets, &samples, now_unix).await
    }

    async fn evaluate_assets(
        &self,
        mut assets: Vec<StoredAsset>,
        samples: &[MetricSample],
        now_unix: i64,
    ) -> Result<EvaluationCycleReport, String> {
        let mut alerts: HashMap<String, StoredAlert> = self
            .store
            .list_alerts()
            .await
            .map_err(|err| err.to_string())?
            .into_iter()
            .map(|alert| (alert.asset_id.clone(), alert))
            .collect();
        let mut report = EvaluationCycleReport {
            checked_assets: assets.len(),
            ..EvaluationCycleReport::default()
        };
        let known: BTreeSet<String> = assets.iter().map(|asset| asset.asset_id.clone()).collect();

        for asset in &mut assets {
            let age_secs = now_unix.saturating_sub(asset.last_seen_unix);
            let silent_since = asset.last_seen_unix.max(self.listening_since_unix);
            if is_heartbeat_tracked_status(&asset.status)
                && now_unix.saturating_sub(silent_since) > self.config.heartbeat_timeout_secs
            {
                asset.status = "offline".to_owned();
                self.store
                    .upsert_asset(asset.clone())
                    .await
                    .map_err(|err| err.to_string())?;
                report.marked_offline += 1;
            }

            // Every sweep compares status and alert, so an alert also opens when a silence
            // ends and closes when a connector reaches its host again.
            let suppressed = self.suppression.is_suppressed(&asset.asset_id, now_unix);
            if suppressed && is_alert_status(&asset.status) {
                report.suppressed_by_maintenance += 1;
            }
            let summary = if asset.status.trim().eq_ignore_ascii_case("offline") {
                offline_summary(asset, age_secs)
            } else {
                status_summary(&asset.status)
            };
            let existing = alerts.get(&asset.asset_id).cloned();
            let store = self.store.as_ref();
            let changed =
                apply_device_status_with(store, asset, existing, &summary, suppressed, now_unix)
                    .await;
            if let Some(alert) = changed.map_err(|err| err.to_string())? {
                alerts.insert(alert.asset_id.clone(), alert.clone());
                self.tell(alert);
            }
        }

        let mut intents = Vec::new();
        for sample in samples {
            let suppressed = self.suppression.is_suppressed(&sample.asset_id, now_unix);
            if suppressed {
                report.suppressed_by_maintenance += 1;
            }
            let emitted = {
                let mut engine = self
                    .alerting
                    .write()
                    .map_err(|_| "alerting engine lock poisoned".to_owned())?;
                engine
                    .evaluate_sample(sample, now_unix, suppressed)
                    .map_err(|err| err.to_string())?
            };
            intents.extend(emitted);
        }
        self.alerting
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .close_orphans(now_unix, |asset_id| known.contains(asset_id));

        report.metric_notifications = intents.len();
        if let Some(engine) = &self.measured_by {
            // The alert of the device says what the rules found.
            self.apply_rules_for(engine, &assets, &mut alerts, now_unix)
                .await?;
            return Ok(report);
        }
        for intent in intents {
            let active = intent.event == NotificationEventKind::Fired;
            let summary = format!("{}: {}", intent.title, intent.summary);
            self.events.publish(HubEvent::AlertChanged {
                asset_id: intent.asset_id,
                active,
                acknowledged: false,
                summary,
            });
        }

        Ok(report)
    }

    /// Spawns periodic heartbeat and alert sweeps until `shutdown` becomes `true` or closes.
    pub fn spawn(mut self, mut shutdown: watch::Receiver<bool>) -> JoinHandle<()> {
        self.listening_since_unix = unix_now();
        let period = self.config.eval_interval.max(Duration::from_millis(1));
        tokio::spawn(async move {
            if *shutdown.borrow() {
                return;
            }
            let mut ticker = time::interval(period);
            ticker.set_missed_tick_behavior(MissedTickBehavior::Skip);
            loop {
                tokio::select! {
                    biased;
                    changed = shutdown.changed() => {
                        if changed.is_err() || *shutdown.borrow() {
                            break;
                        }
                    }
                    _ = ticker.tick() => {
                        if *shutdown.borrow() {
                            break;
                        }
                        if let Err(err) = self.evaluate_tick(unix_now()).await {
                            eprintln!("labtether-hub: alerts not checked: {err}");
                        }
                    }
                }
            }
        })
    }
}

fn is_heartbeat_tracked_status(status: &str) -> bool {
    matches!(
        status.trim().to_ascii_lowercase().as_str(),
        "online" | "degraded"
    )
}

#[cfg(test)]
#[path = "alert_evaluator_tests.rs"]
mod tests;
