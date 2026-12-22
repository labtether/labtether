//! Cleanly-cancellable background maintenance loops for session/presence cleanup,
//! telemetry/log retention pruning, and pending webhook delivery retry.

use std::sync::{Arc, PoisonError, RwLock};
use std::time::Duration;

use labtether_hub_core::auth::AuthService;
use labtether_hub_core::automation::{JobKind, JobPriority, JobQueue};
use labtether_hub_core::operations::RuntimeSettingsStore;
use labtether_hub_core::telemetry::{SyntheticRegistry, TelemetryStore};
use labtether_hub_db::unix_now;
use serde_json::json;
use tokio::sync::{RwLock as AsyncRwLock, watch};
use tokio::task::JoinHandle;
use tokio::time::{self, MissedTickBehavior};

use crate::pg_backing::PgHubRepos;
use crate::routes_parity::ParityApiState;

/// Timing configuration for [`MaintenanceDaemon`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MaintenanceConfig {
    pub session_cleanup_interval: Duration,
    pub retention_interval: Duration,
    pub webhook_retry_interval: Duration,
}

impl Default for MaintenanceConfig {
    fn default() -> Self {
        Self {
            session_cleanup_interval: Duration::from_secs(60),
            retention_interval: Duration::from_secs(300),
            webhook_retry_interval: Duration::from_secs(15),
        }
    }
}

/// Shared background maintenance worker that exits cleanly when `shutdown` signals `true`.
#[derive(Clone)]
pub struct MaintenanceDaemon {
    config: MaintenanceConfig,
    auth: Arc<RwLock<AuthService>>,
    parity: ParityApiState,
    telemetry: Arc<RwLock<TelemetryStore>>,
    synthetics: Arc<RwLock<SyntheticRegistry>>,
    settings: Arc<RwLock<RuntimeSettingsStore>>,
    jobs: Arc<AsyncRwLock<JobQueue>>,
    pg: Option<Arc<PgHubRepos>>,
}

impl MaintenanceDaemon {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        config: MaintenanceConfig,
        auth: Arc<RwLock<AuthService>>,
        parity: ParityApiState,
        telemetry: Arc<RwLock<TelemetryStore>>,
        synthetics: Arc<RwLock<SyntheticRegistry>>,
        settings: Arc<RwLock<RuntimeSettingsStore>>,
        jobs: Arc<AsyncRwLock<JobQueue>>,
        pg: Option<Arc<PgHubRepos>>,
    ) -> Self {
        Self {
            config,
            auth,
            parity,
            telemetry,
            synthetics,
            settings,
            jobs,
            pg,
        }
    }

    /// Prunes expired in-memory sessions, expired Live Activities, and expired PG sessions.
    pub async fn cleanup_sessions_once(&self, now_unix: i64) -> usize {
        let mut removed = self.parity.prune_expired_live_activities(now_unix);
        if let Ok(guard) = self.auth.read() {
            removed += guard.prune_expired_sessions(now_unix).unwrap_or(0);
        }
        if let Some(pg) = &self.pg
            && let Ok(pg_removed) = pg.auth.prune_expired_sessions(now_unix).await
        {
            removed += usize::try_from(pg_removed).unwrap_or(0);
        }
        removed
    }

    /// Prunes metrics, logs, and synthetic results older than the live retention window.
    pub async fn prune_retention_once(&self, now_unix: i64) -> usize {
        let retention_days = self
            .settings
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .retention_days()
            .max(1);
        let cutoff = now_unix.saturating_sub(retention_days.saturating_mul(86_400));
        let mut pruned = 0usize;
        {
            let mut metrics = self
                .telemetry
                .write()
                .unwrap_or_else(PoisonError::into_inner);
            pruned += metrics.prune_before(cutoff);
        }
        {
            let mut syn = self
                .synthetics
                .write()
                .unwrap_or_else(PoisonError::into_inner);
            pruned += syn.prune_before(cutoff);
        }
        if let Some(pg) = &self.pg {
            if let Ok(n) = pg.telemetry_ops.prune_metrics_before(cutoff).await {
                pruned += usize::try_from(n).unwrap_or(0);
            }
            if let Ok(n) = pg.telemetry_ops.prune_logs_before(cutoff).await {
                pruned += usize::try_from(n).unwrap_or(0);
            }
            if let Ok(n) = pg.automation.prune_webhook_deliveries_before(cutoff).await {
                pruned += usize::try_from(n).unwrap_or(0);
            }
        }
        pruned
    }

    /// Re-enqueues due pending PostgreSQL webhook deliveries into the shared [`JobQueue`].
    pub async fn retry_webhooks_once(&self, now_unix: i64) -> usize {
        let Some(pg) = &self.pg else {
            return 0;
        };
        let Ok(due) = pg
            .automation
            .list_pending_webhook_deliveries(now_unix, 32)
            .await
        else {
            return 0;
        };
        let Ok(webhooks) = pg.automation.list_webhooks().await else {
            return 0;
        };
        let mut enqueued = 0usize;
        let mut queue = self.jobs.write().await;
        for delivery in due {
            let Some(wh) = webhooks
                .iter()
                .find(|w| w.id == delivery.webhook_id && w.enabled)
            else {
                continue;
            };
            let payload = json!({
                "url": wh.url,
                "secret": wh.secret_ciphertext,
                "body": delivery.payload,
            });
            let job_id = format!("wh-retry-{}-{}", delivery.id, delivery.attempt_count);
            if queue
                .enqueue(
                    job_id,
                    JobKind::WebhookDelivery,
                    JobPriority::Normal,
                    payload,
                    None,
                    now_unix,
                )
                .is_ok()
            {
                enqueued += 1;
            }
        }
        enqueued
    }

    /// Spawns periodic maintenance sweeps until `shutdown` signals `true` or closes.
    pub fn spawn(self, mut shutdown: watch::Receiver<bool>) -> JoinHandle<()> {
        let session_period = self
            .config
            .session_cleanup_interval
            .max(Duration::from_millis(10));
        let retention_period = self
            .config
            .retention_interval
            .max(Duration::from_millis(10));
        let webhook_period = self
            .config
            .webhook_retry_interval
            .max(Duration::from_millis(10));

        tokio::spawn(async move {
            if *shutdown.borrow() {
                return;
            }
            let mut session_tick = time::interval(session_period);
            let mut retention_tick = time::interval(retention_period);
            let mut webhook_tick = time::interval(webhook_period);
            session_tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
            retention_tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
            webhook_tick.set_missed_tick_behavior(MissedTickBehavior::Skip);

            loop {
                tokio::select! {
                    biased;
                    changed = shutdown.changed() => {
                        if changed.is_err() || *shutdown.borrow() {
                            break;
                        }
                    }
                    _ = session_tick.tick() => {
                        if *shutdown.borrow() {
                            break;
                        }
                        let _ = self.cleanup_sessions_once(unix_now()).await;
                    }
                    _ = retention_tick.tick() => {
                        if *shutdown.borrow() {
                            break;
                        }
                        let _ = self.prune_retention_once(unix_now()).await;
                    }
                    _ = webhook_tick.tick() => {
                        if *shutdown.borrow() {
                            break;
                        }
                        let _ = self.retry_webhooks_once(unix_now()).await;
                    }
                }
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, RwLock};
    use std::time::Duration;

    use labtether_hub_core::TokenRegistry;
    use labtether_hub_core::auth::{AuthService, Role};
    use labtether_hub_core::automation::JobQueue;
    use labtether_hub_core::operations::RuntimeSettingsStore;
    use labtether_hub_core::telemetry::{MetricPoint, SyntheticRegistry, TelemetryStore};
    use labtether_hub_db::MemoryStore;
    use tokio::sync::{RwLock as AsyncRwLock, watch};

    use super::{MaintenanceConfig, MaintenanceDaemon};
    use crate::routes_connectors::ConnectorsApiState;
    use crate::routes_parity::ParityApiState;
    use crate::routes_v2_compat::V2CompatState;
    use crate::ws_broker::AgentBroker;

    /// Risk: expired sessions and aged metrics grow unboundedly or maintenance loops hang on
    /// Hub shutdown.
    #[tokio::test]
    async fn maintenance_prunes_sessions_and_metrics_and_shuts_down_cleanly() {
        let auth = Arc::new(RwLock::new(AuthService::new()));
        {
            let guard = auth.read().unwrap();
            guard
                .create_user("ops", "Ops", Role::Operator, "strong-pass-123")
                .unwrap();
            let _ = guard
                .authenticate_password("ops", "strong-pass-123", 1)
                .unwrap();
        }
        let telemetry = Arc::new(RwLock::new(TelemetryStore::default()));
        telemetry
            .write()
            .unwrap()
            .ingest(MetricPoint {
                asset_id: "node-01".to_owned(),
                metric: "cpu_pct".to_owned(),
                value: 42.0,
                recorded_unix: 100,
            })
            .unwrap();
        let tokens = Arc::new(TokenRegistry::default());
        let parity = ParityApiState::new(
            Arc::clone(&tokens),
            Arc::new(MemoryStore::new()),
            Arc::new(AgentBroker::default()),
            ConnectorsApiState::with_tokens(Arc::clone(&tokens)),
            V2CompatState::with_tokens(tokens),
            false,
            false,
        );
        let daemon = MaintenanceDaemon::new(
            MaintenanceConfig {
                session_cleanup_interval: Duration::from_millis(25),
                retention_interval: Duration::from_millis(25),
                webhook_retry_interval: Duration::from_millis(25),
            },
            auth,
            parity,
            Arc::clone(&telemetry),
            Arc::new(RwLock::new(SyntheticRegistry::default())),
            Arc::new(RwLock::new(RuntimeSettingsStore::new())),
            Arc::new(AsyncRwLock::new(JobQueue::default())),
            None,
        );

        let removed_sessions = daemon.cleanup_sessions_once(i64::MAX / 2).await;
        assert_eq!(removed_sessions, 1);

        let pruned_metrics = daemon.prune_retention_once(40 * 86_400).await;
        assert_eq!(pruned_metrics, 1);
        assert!(telemetry.read().unwrap().is_empty());

        let (tx, rx) = watch::channel(false);
        let handle = daemon.spawn(rx);
        tokio::time::sleep(Duration::from_millis(40)).await;
        tx.send(true).unwrap();
        tokio::time::timeout(Duration::from_secs(2), handle)
            .await
            .expect("maintenance shutdown timeout")
            .expect("maintenance join ok");
    }
}
