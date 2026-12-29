//! Checks the alert rules against what the devices measured last.

use std::collections::HashMap;
use std::sync::PoisonError;

use labtether_hub_core::HubEngine;
use labtether_hub_core::alerting::{MEASUREMENTS, MetricSample};
use labtether_hub_core::device_alerts::apply_rules_with;
use labtether_hub_core::device_details::DeviceMetrics;
use labtether_hub_db::{StoredAlert, StoredAsset};

use super::alert_evaluator::AlertEvaluatorDaemon;
use crate::ws_broker::HubEvent;

/// Oldest measurement that still says something about now.
pub(crate) const FRESH_SECS: i64 = 120;

/// What a device measured, unless that is too old.
pub(crate) fn fresh_metrics(engine: &HubEngine, asset_id: &str, now: i64) -> Option<DeviceMetrics> {
    let metrics = engine.details().get(asset_id).metrics?;
    (now.saturating_sub(metrics.updated_unix) <= FRESH_SECS).then_some(metrics)
}

impl AlertEvaluatorDaemon {
    #[cfg(test)]
    pub(super) async fn samples(&self, now: i64) -> Vec<MetricSample> {
        let Some(engine) = &self.measured_by else {
            return Vec::new();
        };
        let assets = engine.store().list_assets().await.unwrap_or_default();
        self.samples_for(&assets, now)
    }

    pub(super) fn samples_for(&self, assets: &[StoredAsset], now: i64) -> Vec<MetricSample> {
        let Some(engine) = &self.measured_by else {
            return Vec::new();
        };
        let mut samples = Vec::new();
        for asset in assets {
            let Some(metrics) = fresh_metrics(engine, &asset.asset_id, now) else {
                continue;
            };
            let values = [
                metrics.cpu_percent,
                metrics.memory_percent,
                metrics.disk_percent,
            ];
            for ((name, older, _), value) in MEASUREMENTS.iter().zip(values) {
                let Some(value) = value else {
                    continue;
                };
                samples.extend([name, older].map(|metric| MetricSample {
                    asset_id: asset.asset_id.clone(),
                    metric: (*metric).to_owned(),
                    value,
                    timestamp_unix: metrics.updated_unix,
                }));
            }
        }
        samples
    }

    /// Opens, changes and closes the alerts of the devices that are online, reusing the
    /// sweep's pre-fetched assets and alert map so no per-device reads run.
    pub(super) async fn apply_rules_for(
        &self,
        engine: &HubEngine,
        assets: &[StoredAsset],
        alerts: &mut HashMap<String, StoredAlert>,
        now: i64,
    ) -> Result<(), String> {
        let store = engine.store().as_ref();
        let online = |status: &str| status.trim().eq_ignore_ascii_case("online");
        for asset in assets.iter().filter(|asset| online(&asset.status)) {
            let standing = {
                let rules = self.alerting.read();
                let rules = rules.unwrap_or_else(PoisonError::into_inner);
                rules.standing(&asset.asset_id, now)
            };
            let measured = fresh_metrics(engine, &asset.asset_id, now).is_some();
            let suppressed = self.suppression.is_suppressed(&asset.asset_id, now);
            let existing = alerts.get(&asset.asset_id).cloned();
            let changed =
                apply_rules_with(store, asset, existing, standing, measured, suppressed, now).await;
            if let Some(alert) = changed.map_err(|err| err.to_string())? {
                alerts.insert(alert.asset_id.clone(), alert.clone());
                self.tell(alert);
            }
        }
        Ok(())
    }

    pub(super) fn tell(&self, alert: StoredAlert) {
        self.events.publish(HubEvent::AlertChanged {
            asset_id: alert.asset_id,
            active: alert.active,
            acknowledged: alert.acknowledged,
            summary: alert.summary,
        });
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::{Arc, RwLock};

    use labtether_hub_core::HubEngine;
    use labtether_hub_core::alerting::{AlertRule, AlertingEngine, Comparator, Severity};
    use labtether_hub_core::groups::GroupManager;
    use labtether_hub_db::unix_now;
    use labtether_protocol::HeartbeatData;

    use super::super::alert_evaluator::{AlertEvaluatorConfig, AlertEvaluatorDaemon};
    use crate::ws_broker::RealtimeEventBus;

    async fn heartbeat(engine: &HubEngine, status: &str, cpu: Option<&str>) {
        let metadata = cpu.map(|cpu| ("cpu_percent".to_owned(), cpu.to_owned()));
        let beat = HeartbeatData {
            asset_id: "nas01".to_owned(),
            name: "nas01".to_owned(),
            status: status.to_owned(),
            metadata: metadata.into_iter().collect::<BTreeMap<_, _>>(),
            ..HeartbeatData::default()
        };
        engine.accept_heartbeat(&beat).await.expect("heartbeat");
    }

    /// Risk: a rule that a person added never opens an alert, a normal heartbeat closes the
    /// alert while the limit is still passed, or a device that is gone hides behind it.
    #[tokio::test]
    async fn a_rule_opens_and_closes_the_alert_of_a_device() {
        let engine = Arc::new(HubEngine::in_memory());
        let rules = Arc::new(RwLock::new(AlertingEngine::new()));
        let rule = AlertRule {
            id: "rule-1".to_owned(),
            name: "High CPU".to_owned(),
            metric: "cpu_percent".to_owned(),
            comparator: Comparator::Gt,
            threshold: 90.0,
            for_secs: 0,
            severity: Severity::Critical,
            scope_asset_id: None,
            enabled: true,
            created_unix: 1,
            updated_unix: 1,
        };
        rules.write().unwrap().create_rule(rule).expect("rule");
        let daemon = AlertEvaluatorDaemon::new(
            AlertEvaluatorConfig::default(),
            Arc::clone(engine.store()),
            rules,
            Arc::new(RwLock::new(GroupManager::new())),
            RealtimeEventBus::default(),
        )
        .with_measurements(Arc::clone(&engine));
        let sweep = async || {
            let now = unix_now();
            let samples = daemon.samples(now).await;
            daemon.evaluate_once(&samples, now).await.expect("sweep");
            engine.store().get_alert("nas01").await.expect("alert")
        };

        heartbeat(&engine, "online", None).await;
        assert_eq!(sweep().await, None, "nothing was measured");
        heartbeat(&engine, "online", Some("97")).await;
        let alert = sweep().await.expect("an alert");
        assert!(alert.active);
        assert_eq!(alert.summary, "CPU above 90% (High CPU)");

        heartbeat(&engine, "online", Some("95")).await;
        assert!(sweep().await.expect("an alert").active);
        heartbeat(&engine, "offline", None).await;
        assert_eq!(sweep().await.expect("an alert").summary, "Offline");
        heartbeat(&engine, "online", Some("20")).await;
        assert!(!sweep().await.expect("an alert").active);
    }
}
