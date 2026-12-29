//! Alert state transitions for synthetic health checks.
//!
//! Tracks consecutive failures per health check so single-tick blips do not spam alerts,
//! respects active silences and maintenance windows (both on `health-check:<id>` and on
//! any host device whose web service shares the check's target URL), and publishes
//! [`HubEvent::AlertChanged`] only on open/resolve transitions.

use labtether_client_core::endpoints::HealthCheckSummary;
use labtether_hub_db::{StoredAlert, unix_now};

use crate::ws_broker::HubEvent;

use super::V2CompatState;
use super::health_checks::CheckResult;

/// Prefix for alert identifiers produced by health checks.
pub const HEALTH_CHECK_ALERT_PREFIX: &str = "health-check:";

/// Consecutive failed runs required before a health check opens an alert.
pub const FAILURE_THRESHOLD: u32 = 2;

/// Returns the alert `asset_id` for health check `check_id`.
pub fn check_alert_id(check_id: &str) -> String {
    format!("{HEALTH_CHECK_ALERT_PREFIX}{check_id}")
}

#[derive(Debug, Default, Clone)]
pub(super) struct HealthCheckAlertState {
    pub consecutive_failures: u32,
    pub alert: Option<StoredAlert>,
}

fn failure_summary(error: Option<&str>) -> String {
    let reason = error
        .map(str::trim)
        .map(|text| text.trim_end_matches('.'))
        .filter(|text| !text.is_empty());
    match reason {
        Some(reason) => format!("Health check failed ({reason})"),
        None => "Health check failed".to_owned(),
    }
}

impl V2CompatState {
    /// Returns every active or recently resolved alert produced by health checks.
    pub fn health_check_alerts(&self) -> Vec<StoredAlert> {
        self.read_records(|records| {
            records
                .alert_states
                .values()
                .filter_map(|state| state.alert.clone())
                .collect()
        })
    }

    /// Returns the human-readable name for a `health-check:<id>` alert target.
    pub fn health_check_name(&self, asset_id: &str) -> Option<String> {
        let check_id = asset_id.strip_prefix(HEALTH_CHECK_ALERT_PREFIX)?;
        self.read_records(|records| {
            records
                .synthetic_checks
                .iter()
                .find(|check| check.id == check_id)
                .map(|check| check.name.clone())
                .or_else(|| {
                    records
                        .alert_states
                        .get(check_id)
                        .and_then(|state| state.alert.as_ref())
                        .map(|alert| alert.asset_name.clone())
                })
        })
    }

    /// Marks an existing health-check alert as acknowledged.
    pub fn acknowledge_health_check_alert(&self, asset_id: &str) -> Option<StoredAlert> {
        let check_id = asset_id.strip_prefix(HEALTH_CHECK_ALERT_PREFIX)?;
        let now = unix_now();
        self.write_records(|records| {
            let alert = records.alert_states.get_mut(check_id)?.alert.as_mut()?;
            alert.acknowledged = true;
            alert.updated_unix = now;
            alert.acknowledged_unix.get_or_insert(now);
            Some(alert.clone())
        })
    }

    /// Evaluates one completed health check run and publishes [`HubEvent::AlertChanged`]
    /// only when the alert transitions between closed and open.
    pub(super) fn evaluate_check_alert(&self, check: &HealthCheckSummary, result: &CheckResult) {
        let alert_id = check_alert_id(&check.id);
        let now = result.checked_unix;
        let matching_hosts = self.hosts_for_target(&check.target);
        let suppressed = self.suppression.is_suppressed(&alert_id, now)
            || matching_hosts
                .iter()
                .any(|host| self.suppression.is_suppressed(host, now));

        let changed = self.write_records(|records| {
            // Only track checks that still exist and are still enabled with this target.
            let active_check = records
                .synthetic_checks
                .iter()
                .any(|known| known.id == check.id && known.enabled && known.target == check.target);
            if !active_check {
                return None;
            }
            let entry = records.alert_states.entry(check.id.clone()).or_default();
            if result.up {
                entry.consecutive_failures = 0;
                let alert = entry.alert.as_mut().filter(|alert| alert.active)?;
                alert.asset_name.clone_from(&check.name);
                alert.active = false;
                alert.updated_unix = now;
                alert.resolved_unix = Some(now);
                return Some(alert.clone());
            }

            entry.consecutive_failures = entry.consecutive_failures.saturating_add(1);
            if entry.consecutive_failures < FAILURE_THRESHOLD {
                return None;
            }
            if let Some(alert) = entry.alert.as_mut().filter(|alert| alert.active) {
                alert.asset_name.clone_from(&check.name);
                return None;
            }
            if suppressed {
                return None;
            }
            let opened = StoredAlert {
                asset_id: alert_id.clone(),
                asset_name: check.name.clone(),
                summary: failure_summary(result.error.as_deref()),
                active: true,
                acknowledged: false,
                updated_unix: now,
                started_unix: Some(now),
                acknowledged_unix: None,
                resolved_unix: None,
            };
            entry.alert = Some(opened.clone());
            Some(opened)
        });

        if let Some(alert) = changed {
            self.publish_alert(alert);
        }
    }

    /// Resolves any active alert when a health check is disabled, deleted, or repointed.
    pub(super) fn clear_check_alert(&self, check_id: &str, remove_entry: bool) {
        let now = unix_now();
        let resolved = self.write_records(|records| {
            let entry = records.alert_states.get_mut(check_id)?;
            entry.consecutive_failures = 0;
            let resolved = entry.alert.as_mut().and_then(|alert| {
                if !alert.active {
                    return None;
                }
                alert.active = false;
                alert.updated_unix = now;
                alert.resolved_unix = Some(now);
                Some(alert.clone())
            });
            if remove_entry {
                records.alert_states.remove(check_id);
            }
            resolved
        });
        if let Some(alert) = resolved {
            self.publish_alert(alert);
        }
    }

    fn hosts_for_target(&self, target: &str) -> Vec<String> {
        let target = target.trim().trim_end_matches('/');
        self.read_records(|records| {
            records
                .web_services
                .iter()
                .filter(|svc| {
                    svc.url
                        .as_deref()
                        .map(|url| url.trim().trim_end_matches('/'))
                        .is_some_and(|url| url.eq_ignore_ascii_case(target))
                })
                .map(|svc| svc.host_asset_id.clone())
                .collect()
        })
    }

    fn publish_alert(&self, alert: StoredAlert) {
        if let Some(events) = &self.events {
            events.publish(HubEvent::AlertChanged {
                asset_id: alert.asset_id,
                active: alert.active,
                acknowledged: alert.acknowledged,
                summary: alert.summary,
            });
        }
    }
}
