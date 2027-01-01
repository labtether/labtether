//! Opening, updating and closing a device's alert as its status changes.

use std::sync::{Arc, RwLock};

use labtether_hub_db::{HubStore, NEVER_SEEN, StoreError, StoredAlert, StoredAsset};

use crate::alerting::{AlertingEngine, Severity, Standing, is_rule_summary};
use crate::groups::GroupManager;

/// Whether an alert says that the device is gone, that it reported a problem, or that it
/// broke an alert rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlertKind {
    Offline,
    Status,
    Rule,
    HealthCheck,
}

impl AlertKind {
    /// Reads the kind from the stored summary, including summaries of older Hubs.
    pub fn of_summary(summary: &str) -> Self {
        if is_rule_summary(summary) {
            Self::Rule
        } else if summary.starts_with("Health check ") {
            Self::HealthCheck
        } else if summary.to_ascii_lowercase().contains("offline") {
            Self::Offline
        } else {
            Self::Status
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Offline => "offline",
            Self::Status => "status",
            Self::Rule => "rule",
            Self::HealthCheck => "health_check",
        }
    }

    /// A rule has a severity of its own, so this is only what counts without it.
    const fn severity(self) -> Severity {
        match self {
            Self::Offline | Self::HealthCheck => Severity::Critical,
            Self::Status | Self::Rule => Severity::Warning,
        }
    }
}

type SuppressionSources = (Arc<RwLock<GroupManager>>, Arc<RwLock<AlertingEngine>>);

/// Reads silences and maintenance windows that keep a device's alert from opening, and the
/// rules that say how serious one is.
#[derive(Debug, Clone, Default)]
pub struct AlertSuppression {
    sources: Option<SuppressionSources>,
}

impl AlertSuppression {
    pub fn new(groups: Arc<RwLock<GroupManager>>, alerting: Arc<RwLock<AlertingEngine>>) -> Self {
        Self {
            sources: Some((groups, alerting)),
        }
    }

    pub fn is_silenced(&self, asset_id: &str, now: i64) -> bool {
        self.sources.as_ref().is_some_and(|(_, alerting)| {
            let engine = alerting.read().unwrap_or_else(|err| err.into_inner());
            engine.is_silenced("", asset_id, now)
        })
    }

    /// How serious the alert of a device with this text is.
    pub fn severity(&self, asset_id: &str, summary: &str) -> Severity {
        let kind = AlertKind::of_summary(summary);
        let of_rule = self.sources.as_ref().filter(|_| kind == AlertKind::Rule);
        let of_rule = of_rule.and_then(|(_, alerting)| {
            let engine = alerting.read().unwrap_or_else(|err| err.into_inner());
            engine.severity_of_summary(asset_id, summary)
        });
        of_rule.unwrap_or(kind.severity())
    }

    pub fn is_suppressed(&self, asset_id: &str, now: i64) -> bool {
        let in_maintenance = self.sources.as_ref().is_some_and(|(groups, _)| {
            let groups = groups.read().unwrap_or_else(|err| err.into_inner());
            groups.is_in_maintenance(asset_id, now).suppress_alerts
        });
        in_maintenance || self.is_silenced(asset_id, now)
    }
}

/// Whether `status` is one that needs an alert.
pub fn is_alert_status(status: &str) -> bool {
    matches!(
        status.trim().to_ascii_lowercase().as_str(),
        "degraded" | "offline" | "error"
    )
}

/// Alert text for a status the device reported itself.
pub fn status_summary(status: &str) -> String {
    let lower = status.trim().to_ascii_lowercase();
    let mut chars = lower.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_ascii_uppercase().to_string() + chars.as_str()
    })
}

/// Alert text for a device or connector that stopped answering `age_secs` ago.
pub fn offline_summary(asset: &StoredAsset, age_secs: i64) -> String {
    if asset.last_seen_unix == NEVER_SEEN {
        return "Offline".to_owned();
    }
    let minutes = (age_secs.max(60) + 30) / 60;
    let unit = if minutes == 1 { "minute" } else { "minutes" };
    let what = if asset.asset_id.contains(':') {
        "answer"
    } else {
        "heartbeat"
    };
    format!("Offline, no {what} for {minutes} {unit}")
}

/// Opens, changes or closes the alert of `asset` to match its status.
///
/// Returns the alert when it changed. An open alert keeps its start time and its
/// acknowledgement, except the alert of a rule: a bad status is then a new problem, which
/// nobody has seen yet. While `suppressed`, no new alert opens.
pub async fn apply_device_status(
    store: &dyn HubStore,
    asset: &StoredAsset,
    summary: &str,
    suppressed: bool,
    now: i64,
) -> Result<Option<StoredAlert>, StoreError> {
    let existing = store.get_alert(&asset.asset_id).await?;
    apply_device_status_with(store, asset, existing, summary, suppressed, now).await
}

/// Like [`apply_device_status`], reusing a pre-fetched alert row so periodic sweeps
/// avoid one `get_alert` query per device.
pub async fn apply_device_status_with(
    store: &dyn HubStore,
    asset: &StoredAsset,
    existing: Option<StoredAlert>,
    summary: &str,
    suppressed: bool,
    now: i64,
) -> Result<Option<StoredAlert>, StoreError> {
    let status = asset.status.trim().to_ascii_lowercase();
    let open = existing.filter(|alert| alert.active);
    let changed = if is_alert_status(&status) {
        let same_problem =
            open.filter(|alert| AlertKind::of_summary(&alert.summary) != AlertKind::Rule);
        match same_problem {
            Some(mut alert) => {
                if AlertKind::of_summary(&alert.summary) == AlertKind::of_summary(summary) {
                    return Ok(None);
                }
                alert.asset_name = display_name(asset);
                alert.summary = summary.to_owned();
                alert.updated_unix = now;
                alert
            }
            None if suppressed => return Ok(None),
            None => StoredAlert {
                asset_id: asset.asset_id.clone(),
                asset_name: display_name(asset),
                summary: summary.to_owned(),
                active: true,
                updated_unix: now,
                started_unix: Some(now),
                ..StoredAlert::default()
            },
        }
    } else if status == "online" {
        // An online device can still break a rule. See `apply_rules`.
        let by_status =
            |alert: &StoredAlert| AlertKind::of_summary(&alert.summary) != AlertKind::Rule;
        let Some(mut alert) = open.filter(by_status) else {
            return Ok(None);
        };
        alert.asset_name = display_name(asset);
        alert.active = false;
        alert.updated_unix = now;
        alert.resolved_unix = Some(now);
        alert
    } else {
        return Ok(None);
    };
    store.upsert_alert(changed.clone()).await?;
    Ok(Some(changed))
}

/// Opens, changes or closes the alert of an online device to match the alert rules.
///
/// `measured` is whether the device sent measurements that count now. Without them nothing
/// opens, and an open alert stays as long as a rule applies.
pub async fn apply_rules(
    store: &dyn HubStore,
    asset: &StoredAsset,
    standing: Standing,
    measured: bool,
    suppressed: bool,
    now: i64,
) -> Result<Option<StoredAlert>, StoreError> {
    let existing = store.get_alert(&asset.asset_id).await?;
    apply_rules_with(store, asset, existing, standing, measured, suppressed, now).await
}

/// Like [`apply_rules`], reusing a pre-fetched alert row so periodic sweeps avoid one
/// `get_alert` query per online device.
pub async fn apply_rules_with(
    store: &dyn HubStore,
    asset: &StoredAsset,
    existing: Option<StoredAlert>,
    standing: Standing,
    measured: bool,
    suppressed: bool,
    now: i64,
) -> Result<Option<StoredAlert>, StoreError> {
    let open = existing.filter(|alert| alert.active);
    if let Some(alert) = &open
        && AlertKind::of_summary(&alert.summary) != AlertKind::Rule
    {
        return Ok(None);
    }
    let changed = match (standing, open) {
        (Standing::Firing { summary, .. }, Some(alert)) if measured && alert.summary != summary => {
            StoredAlert {
                asset_name: display_name(asset),
                summary,
                updated_unix: now,
                ..alert
            }
        }
        (Standing::Firing { summary, .. }, None) if measured && !suppressed => StoredAlert {
            asset_id: asset.asset_id.clone(),
            asset_name: display_name(asset),
            summary,
            active: true,
            updated_unix: now,
            started_unix: Some(now),
            ..StoredAlert::default()
        },
        (standing @ (Standing::Clear | Standing::NoRules), Some(alert))
            if measured || standing == Standing::NoRules =>
        {
            StoredAlert {
                asset_name: display_name(asset),
                active: false,
                updated_unix: now,
                resolved_unix: Some(now),
                ..alert
            }
        }
        _ => return Ok(None),
    };
    store.upsert_alert(changed.clone()).await?;
    Ok(Some(changed))
}

fn display_name(asset: &StoredAsset) -> String {
    let name = asset.name.trim();
    if name.is_empty() {
        asset.asset_id.clone()
    } else {
        name.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use labtether_hub_db::MemoryStore;

    use super::*;

    fn device(status: &str) -> StoredAsset {
        StoredAsset {
            asset_id: "nas01".to_owned(),
            name: "nas01".to_owned(),
            status: status.to_owned(),
            last_seen_unix: 1,
            ..StoredAsset::default()
        }
    }

    /// Risk: somebody acknowledged high memory, the device then goes offline, and nobody is
    /// told because the alert still counts as acknowledged.
    #[tokio::test]
    async fn a_device_that_goes_offline_is_a_new_problem_after_an_acknowledged_rule() {
        let of_rule = StoredAlert {
            asset_id: "nas01".to_owned(),
            summary: "Memory 91% for 5 minutes (limit 90%)".to_owned(),
            active: true,
            acknowledged: true,
            started_unix: Some(100),
            updated_unix: 100,
            ..StoredAlert::default()
        };
        assert_eq!(AlertKind::of_summary(&of_rule.summary), AlertKind::Rule);
        let store = MemoryStore::new();
        store.upsert_asset(device("online")).await.unwrap();
        store.upsert_alert(of_rule).await.unwrap();

        let offline = device("offline");
        let text = "Offline, no heartbeat for 2 minutes";
        let silenced = apply_device_status(&store, &offline, text, true, 400).await;
        assert_eq!(silenced.unwrap(), None);

        for (status, text) in [("degraded", "Degraded"), ("offline", text)] {
            let asset = device(status);
            let changed = apply_device_status(&store, &asset, text, false, 500).await;
            let alert = changed.unwrap().unwrap();
            assert!(alert.active && !alert.acknowledged, "{status}");
            assert_eq!(alert.started_unix, Some(500), "{status}");
            assert_eq!(alert.summary, text);
        }

        // Acknowledged while degraded: the same problem got worse.
        let mut seen = store.get_alert("nas01").await.unwrap().unwrap();
        seen.acknowledged = true;
        seen.summary = "Degraded".to_owned();
        store.upsert_alert(seen).await.unwrap();
        let changed = apply_device_status(&store, &offline, text, false, 900).await;
        let alert = changed.unwrap().unwrap();
        assert!(alert.acknowledged);
        assert_eq!(alert.started_unix, Some(500));
    }
}
