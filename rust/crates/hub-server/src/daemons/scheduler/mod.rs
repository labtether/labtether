//! Recurring schedule runner and bounded job queue daemon.

mod webhook;

#[cfg(test)]
mod tests;

use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use labtether_hub_core::automation::{
    AutomationError, Job, JobKind, JobPriority, JobQueue, ScheduleClaim, ScheduleManager,
    WebhookPolicy,
};
use thiserror::Error;
use tokio::sync::{RwLock, watch};
use tokio::task::JoinHandle;
use tokio::time::{MissedTickBehavior, interval};

pub use webhook::{DeliveryOutcome, SIGNATURE_HEADER, WebhookDispatcher, WebhookJobPayload};

const MAX_CLAIMS_PER_TICK: usize = 64;
const MAX_JOBS_PER_TICK: usize = 64;

/// Configuration for [`SchedulerDaemon`] and [`WebhookDispatcher`].
#[derive(Clone, PartialEq, Eq)]
pub struct SchedulerConfig {
    pub tick_interval: Duration,
    pub worker_id: String,
    pub lease_secs: u64,
    pub webhook_policy: WebhookPolicy,
    pub webhook_timeout: Duration,
    /// When `true`, webhook TLS handshakes require hybrid `X25519MLKEM768`.
    /// Leave `false` for external receivers that may not yet support ML-KEM.
    pub strict_pq: bool,
    pub ca_pem: Option<String>,
}

impl Default for SchedulerConfig {
    fn default() -> Self {
        Self {
            tick_interval: Duration::from_secs(1),
            worker_id: "hub-scheduler".to_owned(),
            lease_secs: 60,
            webhook_policy: WebhookPolicy::strict(),
            webhook_timeout: Duration::from_secs(10),
            strict_pq: false,
            ca_pem: None,
        }
    }
}

impl fmt::Debug for SchedulerConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SchedulerConfig")
            .field("tick_interval", &self.tick_interval)
            .field("worker_id", &self.worker_id)
            .field("lease_secs", &self.lease_secs)
            .field("webhook_policy", &self.webhook_policy)
            .field("webhook_timeout", &self.webhook_timeout)
            .field("strict_pq", &self.strict_pq)
            .field("ca_pem", &self.ca_pem.as_deref().map(|_| "[PROVIDED]"))
            .finish()
    }
}

/// Errors returned when constructing or running the scheduler daemon.
#[derive(Debug, Error)]
pub enum SchedulerError {
    #[error("invalid scheduler configuration: {0}")]
    InvalidConfig(String),
    #[error("tls configuration failed: {0}")]
    Tls(String),
    #[error("automation error: {0}")]
    Automation(#[from] AutomationError),
}

/// Summary counters produced by one [`SchedulerDaemon::tick_once`] pass.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TickReport {
    pub reclaimed_jobs: usize,
    pub claimed_schedules: usize,
    pub enqueued_jobs: usize,
    pub enqueue_errors: usize,
    pub completed_jobs: usize,
    pub failed_jobs: usize,
}

/// Background worker claiming due schedules, enqueueing deterministic jobs,
/// and executing queued work with bounded retries.
///
/// `JobKind::ScheduleRun` validates the claimed payload and marks it succeeded;
/// `JobKind::WebhookDelivery` dispatches [`WebhookJobPayload`] through
/// [`WebhookDispatcher`]. Other job kinds fail explicitly until an agent
/// executor is wired to the queue.
#[derive(Clone)]
pub struct SchedulerDaemon {
    config: SchedulerConfig,
    schedules: Arc<RwLock<ScheduleManager>>,
    jobs: Arc<RwLock<JobQueue>>,
    dispatcher: WebhookDispatcher,
    claim_seq: Arc<AtomicU64>,
}

impl fmt::Debug for SchedulerDaemon {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SchedulerDaemon")
            .field("config", &self.config)
            .field("dispatcher", &self.dispatcher)
            .finish_non_exhaustive()
    }
}

impl SchedulerDaemon {
    /// Creates a daemon sharing the given schedule manager, job queue, and dispatcher.
    pub fn new(
        config: SchedulerConfig,
        schedules: Arc<RwLock<ScheduleManager>>,
        jobs: Arc<RwLock<JobQueue>>,
        dispatcher: WebhookDispatcher,
    ) -> Result<Self, SchedulerError> {
        if config.tick_interval.is_zero() {
            return Err(SchedulerError::InvalidConfig(
                "tick_interval must be greater than zero".to_owned(),
            ));
        }
        if config.worker_id.trim().is_empty() {
            return Err(SchedulerError::InvalidConfig(
                "worker_id is required".to_owned(),
            ));
        }
        if config.lease_secs == 0 {
            return Err(SchedulerError::InvalidConfig(
                "lease_secs must be greater than zero".to_owned(),
            ));
        }
        Ok(Self {
            config,
            schedules,
            jobs,
            dispatcher,
            claim_seq: Arc::new(AtomicU64::new(0)),
        })
    }

    /// Creates a daemon and builds its [`WebhookDispatcher`] from `config`.
    pub fn from_config(
        config: SchedulerConfig,
        schedules: Arc<RwLock<ScheduleManager>>,
        jobs: Arc<RwLock<JobQueue>>,
    ) -> Result<Self, SchedulerError> {
        let dispatcher = WebhookDispatcher::from_config(&config)?;
        Self::new(config, schedules, jobs, dispatcher)
    }

    pub fn config(&self) -> &SchedulerConfig {
        &self.config
    }

    pub fn dispatcher(&self) -> &WebhookDispatcher {
        &self.dispatcher
    }

    /// Runs one scheduler tick at `now_unix` without holding locks across I/O.
    pub async fn tick_once(&self, now_unix: i64) -> Result<TickReport, SchedulerError> {
        let mut report = TickReport::default();
        let claims = {
            let mut schedules = self.schedules.write().await;
            schedules.claim_due(now_unix, MAX_CLAIMS_PER_TICK)?
        };
        report.claimed_schedules = claims.len();

        {
            let mut jobs = self.jobs.write().await;
            report.reclaimed_jobs = jobs.reclaim_stale(now_unix, self.config.lease_secs).len();
            for claim in claims {
                let payload = match serde_json::to_value(&claim) {
                    Ok(value) => value,
                    Err(_) => {
                        report.enqueue_errors += 1;
                        continue;
                    }
                };
                match jobs.enqueue(
                    claim.job_id,
                    JobKind::ScheduleRun,
                    JobPriority::Normal,
                    payload,
                    None,
                    now_unix,
                ) {
                    Ok(_) => report.enqueued_jobs += 1,
                    Err(AutomationError::DuplicateId(_)) => {}
                    Err(_) => report.enqueue_errors += 1,
                }
            }
        }

        for _ in 0..MAX_JOBS_PER_TICK {
            let seq = self.claim_seq.fetch_add(1, Ordering::Relaxed);
            let lock_token = format!("{}:{now_unix}:{seq}", self.config.worker_id.trim());
            let job = {
                let mut jobs = self.jobs.write().await;
                jobs.claim_next(now_unix, &lock_token)?
            };
            let Some(job) = job else {
                break;
            };
            let result = self.execute_job(&job, now_unix).await;
            let mut jobs = self.jobs.write().await;
            match result {
                Ok(()) => {
                    if jobs.complete(&job.id, &lock_token, now_unix).is_ok() {
                        report.completed_jobs += 1;
                    }
                }
                Err(err) => {
                    if jobs.fail(&job.id, &lock_token, &err, now_unix).is_ok() {
                        report.failed_jobs += 1;
                    }
                }
            }
        }

        Ok(report)
    }

    /// Spawns the scheduler loop until `shutdown` becomes `true` or closes.
    pub fn spawn(self, mut shutdown: watch::Receiver<bool>) -> JoinHandle<()> {
        let tick_interval = self.config.tick_interval;
        tokio::spawn(async move {
            let mut ticker = interval(tick_interval);
            ticker.set_missed_tick_behavior(MissedTickBehavior::Skip);
            loop {
                tokio::select! {
                    biased;
                    () = wait_for_shutdown(&mut shutdown) => break,
                    _ = ticker.tick() => {
                        let _ = self.tick_once(current_unix_secs()).await;
                    }
                }
            }
        })
    }

    async fn execute_job(&self, job: &Job, now_unix: i64) -> Result<(), String> {
        match job.kind {
            JobKind::ScheduleRun => {
                let claim: ScheduleClaim = serde_json::from_value(job.payload.clone())
                    .map_err(|err| format!("invalid schedule job payload: {err}"))?;
                let has_action = claim
                    .action_id
                    .as_deref()
                    .is_some_and(|s| !s.trim().is_empty());
                if !has_action && claim.command.trim().is_empty() {
                    return Err("schedule job has neither action_id nor command".to_owned());
                }
                Ok(())
            }
            JobKind::WebhookDelivery => {
                let target: WebhookJobPayload = serde_json::from_value(job.payload.clone())
                    .map_err(|err| format!("invalid webhook job payload: {err}"))?;
                let outcome = self
                    .dispatcher
                    .deliver_json(&target.url, &target.secret, &target.body, now_unix)
                    .await;
                if outcome.delivered {
                    Ok(())
                } else {
                    Err(outcome
                        .error
                        .unwrap_or_else(|| "webhook delivery failed".to_owned()))
                }
            }
            JobKind::TerminalCommand | JobKind::ActionRun | JobKind::UpdateRun => {
                Err("no scheduler executor registered for this job kind".to_owned())
            }
        }
    }
}

async fn wait_for_shutdown(rx: &mut watch::Receiver<bool>) {
    if *rx.borrow() {
        return;
    }
    while rx.changed().await.is_ok() {
        if *rx.borrow() {
            return;
        }
    }
}

fn current_unix_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|d| i64::try_from(d.as_secs()).ok())
        .unwrap_or(0)
}
