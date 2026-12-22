//! Keeps the incidents in step with the alerts.

use std::sync::{Arc, PoisonError};
use std::time::Duration;

use labtether_hub_core::alerting::Severity as AlertSeverity;
use labtether_hub_core::incidents::{CurrentAlert, Relations, RuleChange, Severity, follow_alerts};
use labtether_hub_db::{StoredAlert, unix_now};
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tokio::time::{MissedTickBehavior, interval};

use super::{IncidentChange, Incidents};
use crate::http_util::random_id;

const EVERY: Duration = Duration::from_secs(10);

impl From<RuleChange> for IncidentChange {
    fn from(change: RuleChange) -> Self {
        match change {
            RuleChange::Alerts => Self::Alerts,
            RuleChange::Grew => Self::Grew,
            RuleChange::Resolved => Self::Resolved,
            RuleChange::Reopened => Self::Reopened,
            RuleChange::Opened => Self::Opened,
        }
    }
}

impl Incidents {
    /// Compares alerts and incidents once and saves what changed.
    pub async fn look(&self, now: i64) -> Result<(), String> {
        let changing = self.change().await;
        let alerts = self.inner.fleet.store.list_alerts().await;
        let alerts = alerts.map_err(|err| err.to_string())?;
        let alerts: Vec<CurrentAlert> = alerts
            .into_iter()
            .filter_map(|alert| self.current(alert, now))
            .collect();
        let relations = self.relations();
        let known = self.list();
        let changed = follow_alerts(
            now,
            known.iter().map(Arc::as_ref),
            &alerts,
            &relations,
            || random_id("inc"),
        );
        for changed in changed {
            let opened = changed.change == RuleChange::Opened;
            let saved = async {
                if opened {
                    self.make_room(&changing).await?;
                }
                self.save(&changing, changed.incident, changed.change.into(), "")
                    .await
            };
            // What could not be saved is still different at the next look.
            saved.await.map_err(|err| err.message().to_owned())?;
        }
        Ok(())
    }

    fn current(&self, alert: StoredAlert, now: i64) -> Option<CurrentAlert> {
        let suppression = &self.inner.fleet.suppression;
        Some(CurrentAlert {
            // Only alerts of an older Hub have no start. What they belong to is unknown.
            started_unix: alert.started_unix?,
            suppressed: alert.active && suppression.is_suppressed(&alert.asset_id, now),
            severity: match suppression.severity(&alert.asset_id, &alert.summary) {
                AlertSeverity::Info => Severity::Low,
                AlertSeverity::Warning => Severity::Medium,
                AlertSeverity::Critical => Severity::Critical,
            },
            asset_id: alert.asset_id,
            asset_name: alert.asset_name,
            summary: alert.summary,
            active: alert.active,
            acknowledged: alert.acknowledged,
            resolved_unix: alert.resolved_unix,
        })
    }

    fn relations(&self) -> Relations {
        let fleet = &self.inner.fleet;
        let mut relations = Relations::default();
        let groups = {
            let groups = fleet.groups.read();
            groups.unwrap_or_else(PoisonError::into_inner).list_groups()
        };
        for group in groups {
            relations.add_group(&group.name, &group.member_asset_ids);
        }
        for edge in fleet.edges.list() {
            relations.add_connection(&edge.source_asset_id, &edge.target_asset_id);
        }
        relations
    }

    /// Looks every few seconds until `shutdown` signals `true` or closes.
    pub(crate) fn spawn(self, mut shutdown: watch::Receiver<bool>) -> JoinHandle<()> {
        tokio::spawn(async move {
            let mut ticker = interval(EVERY);
            ticker.set_missed_tick_behavior(MissedTickBehavior::Skip);
            let mut failed = false;
            loop {
                tokio::select! {
                    biased;
                    changed = shutdown.changed() => {
                        if changed.is_err() || *shutdown.borrow() {
                            return;
                        }
                    }
                    _ = ticker.tick() => {
                        let result = self.look(unix_now()).await;
                        if let Err(err) = &result && !failed {
                            eprintln!("labtether-hub: incidents not up to date: {err}");
                        }
                        failed = result.is_err();
                    }
                }
            }
        })
    }
}
