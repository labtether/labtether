//! Bounded FIFO/priority job queue with lease tokens, retries, backoff, and cancellation.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{AutomationError, RetryBackoff};

const DEFAULT_CAPACITY: usize = 1024;
const DEFAULT_MAX_ATTEMPTS: u32 = 5;

/// Categories of asynchronous hub work.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobKind {
    TerminalCommand,
    ActionRun,
    UpdateRun,
    ScheduleRun,
    WebhookDelivery,
}

/// Lifecycle state of a queued job.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobStatus {
    Queued,
    Running,
    Succeeded,
    Failed,
    Cancelled,
}

impl JobStatus {
    pub fn is_active(self) -> bool {
        matches!(self, Self::Queued | Self::Running)
    }

    pub fn is_terminal(self) -> bool {
        !self.is_active()
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Running => "running",
            Self::Succeeded => "succeeded",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }
}

/// Dispatch priority ordered from lowest (`Low`) to highest (`Critical`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobPriority {
    Low = 0,
    #[default]
    Normal = 1,
    High = 2,
    Critical = 3,
}

/// Queue bounds and retry defaults.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobQueueConfig {
    pub capacity: usize,
    pub default_max_attempts: u32,
    pub backoff: RetryBackoff,
}

impl Default for JobQueueConfig {
    fn default() -> Self {
        Self {
            capacity: DEFAULT_CAPACITY,
            default_max_attempts: DEFAULT_MAX_ATTEMPTS,
            backoff: RetryBackoff::default(),
        }
    }
}

impl JobQueueConfig {
    pub fn validate(&self) -> Result<(), AutomationError> {
        if self.capacity == 0 {
            return Err(AutomationError::InvalidJob(
                "queue capacity must be at least 1".to_owned(),
            ));
        }
        if self.default_max_attempts == 0 {
            return Err(AutomationError::InvalidJob(
                "default_max_attempts must be at least 1".to_owned(),
            ));
        }
        RetryBackoff::new(
            self.backoff.base_secs,
            self.backoff.max_secs,
            self.backoff.max_attempts,
        )?;
        Ok(())
    }
}

/// Single job record managed by [`JobQueue`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Job {
    pub id: String,
    pub kind: JobKind,
    pub priority: JobPriority,
    pub status: JobStatus,
    pub payload: Value,
    pub attempts: u32,
    pub max_attempts: u32,
    pub last_error: String,
    pub available_unix: i64,
    pub created_unix: i64,
    pub updated_unix: i64,
    pub locked_unix: Option<i64>,
    #[serde(skip_serializing)]
    pub lock_token: Option<String>,
    pub completed_unix: Option<i64>,
    pub cancelled_unix: Option<i64>,
    sequence: u64,
}

/// Bounded in-memory FIFO/priority job queue.
#[derive(Debug, Clone, Default)]
pub struct JobQueue {
    config: JobQueueConfig,
    jobs: BTreeMap<String, Job>,
    next_sequence: u64,
}

impl JobQueue {
    pub fn new(config: JobQueueConfig) -> Result<Self, AutomationError> {
        config.validate()?;
        Ok(Self {
            config,
            jobs: BTreeMap::new(),
            next_sequence: 0,
        })
    }

    pub fn active_len(&self) -> usize {
        self.jobs
            .values()
            .filter(|job| job.status.is_active())
            .count()
    }

    pub fn total_len(&self) -> usize {
        self.jobs.len()
    }

    pub fn get(&self, job_id: &str) -> Option<&Job> {
        self.jobs.get(job_id.trim())
    }

    pub fn enqueue(
        &mut self,
        id: String,
        kind: JobKind,
        priority: JobPriority,
        payload: Value,
        max_attempts: Option<u32>,
        now_unix: i64,
    ) -> Result<Job, AutomationError> {
        let id = id.trim().to_owned();
        if id.is_empty() {
            return Err(AutomationError::InvalidJob("job id is required".to_owned()));
        }
        if self.jobs.contains_key(&id) {
            return Err(AutomationError::DuplicateId(id));
        }
        if self.active_len() >= self.config.capacity {
            return Err(AutomationError::QueueFull(self.config.capacity));
        }
        let max_attempts = max_attempts.unwrap_or(self.config.default_max_attempts);
        if max_attempts == 0 {
            return Err(AutomationError::InvalidJob(
                "max_attempts must be at least 1".to_owned(),
            ));
        }
        let sequence = self.next_sequence;
        self.next_sequence = self.next_sequence.saturating_add(1);
        let job = Job {
            id: id.clone(),
            kind,
            priority,
            status: JobStatus::Queued,
            payload,
            attempts: 0,
            max_attempts,
            last_error: String::new(),
            available_unix: now_unix,
            created_unix: now_unix,
            updated_unix: now_unix,
            locked_unix: None,
            lock_token: None,
            completed_unix: None,
            cancelled_unix: None,
            sequence,
        };
        self.jobs.insert(id, job.clone());
        Ok(job)
    }

    /// Returns `true` when a job is ready to claim or has an expired lease at `now_unix`.
    pub fn has_work(&self, now_unix: i64, lease_timeout_secs: u64) -> bool {
        let timeout = i64::try_from(lease_timeout_secs).unwrap_or(i64::MAX);
        self.jobs.values().any(|job| match job.status {
            JobStatus::Queued => job.available_unix <= now_unix,
            JobStatus::Running => job
                .locked_unix
                .is_some_and(|at| at.saturating_add(timeout) <= now_unix),
            _ => false,
        })
    }

    /// Claims the highest-priority ready job, breaking ties by earliest availability then FIFO.
    pub fn claim_next(
        &mut self,
        now_unix: i64,
        lock_token: &str,
    ) -> Result<Option<Job>, AutomationError> {
        let token = lock_token.trim();
        if token.is_empty() {
            return Err(AutomationError::InvalidJob(
                "lock token is required".to_owned(),
            ));
        }
        let chosen_id = self
            .jobs
            .values()
            .filter(|job| job.status == JobStatus::Queued && job.available_unix <= now_unix)
            .min_by(|a, b| {
                b.priority
                    .cmp(&a.priority)
                    .then_with(|| a.available_unix.cmp(&b.available_unix))
                    .then_with(|| a.sequence.cmp(&b.sequence))
            })
            .map(|job| job.id.clone());

        let Some(job_id) = chosen_id else {
            return Ok(None);
        };
        let job = self
            .jobs
            .get_mut(&job_id)
            .ok_or_else(|| AutomationError::JobNotFound(job_id.clone()))?;
        job.status = JobStatus::Running;
        job.attempts = job.attempts.saturating_add(1);
        job.locked_unix = Some(now_unix);
        job.lock_token = Some(token.to_owned());
        job.updated_unix = now_unix;
        Ok(Some(job.clone()))
    }

    pub fn complete(
        &mut self,
        job_id: &str,
        lock_token: &str,
        now_unix: i64,
    ) -> Result<Job, AutomationError> {
        let job = self.running_job_mut(job_id, lock_token)?;
        job.status = JobStatus::Succeeded;
        job.locked_unix = None;
        job.lock_token = None;
        job.completed_unix = Some(now_unix);
        job.updated_unix = now_unix;
        Ok(job.clone())
    }

    /// Records a failed attempt; re-queues with bounded backoff until `max_attempts` is hit.
    pub fn fail(
        &mut self,
        job_id: &str,
        lock_token: &str,
        error: &str,
        now_unix: i64,
    ) -> Result<Job, AutomationError> {
        let backoff = self.config.backoff;
        let job = self.running_job_mut(job_id, lock_token)?;
        apply_failure(job, error, now_unix, backoff);
        Ok(job.clone())
    }

    pub fn cancel(&mut self, job_id: &str, now_unix: i64) -> Result<Job, AutomationError> {
        let key = job_id.trim();
        let job = self
            .jobs
            .get_mut(key)
            .ok_or_else(|| AutomationError::JobNotFound(key.to_owned()))?;
        if job.status.is_terminal() {
            return Err(AutomationError::InvalidJobState {
                job_id: key.to_owned(),
                status: job.status.as_str().to_owned(),
            });
        }
        job.status = JobStatus::Cancelled;
        job.locked_unix = None;
        job.lock_token = None;
        job.cancelled_unix = Some(now_unix);
        job.updated_unix = now_unix;
        Ok(job.clone())
    }

    /// Re-queues or fails running jobs whose lease exceeded `lease_timeout_secs`.
    pub fn reclaim_stale(&mut self, now_unix: i64, lease_timeout_secs: u64) -> Vec<Job> {
        let timeout = i64::try_from(lease_timeout_secs).unwrap_or(i64::MAX);
        let backoff = self.config.backoff;
        let mut reclaimed = Vec::new();
        for job in self.jobs.values_mut() {
            if job.status != JobStatus::Running {
                continue;
            }
            let Some(locked_at) = job.locked_unix else {
                continue;
            };
            if locked_at.saturating_add(timeout) <= now_unix {
                apply_failure(job, "lease expired", now_unix, backoff);
                reclaimed.push(job.clone());
            }
        }
        reclaimed
    }

    pub fn purge_finished(&mut self, older_than_unix: i64) -> usize {
        let before = self.jobs.len();
        self.jobs
            .retain(|_, job| !(job.status.is_terminal() && job.updated_unix < older_than_unix));
        before - self.jobs.len()
    }

    fn running_job_mut(
        &mut self,
        job_id: &str,
        lock_token: &str,
    ) -> Result<&mut Job, AutomationError> {
        let key = job_id.trim();
        let job = self
            .jobs
            .get_mut(key)
            .ok_or_else(|| AutomationError::JobNotFound(key.to_owned()))?;
        if job.status != JobStatus::Running {
            return Err(AutomationError::InvalidJobState {
                job_id: key.to_owned(),
                status: job.status.as_str().to_owned(),
            });
        }
        if job.lock_token.as_deref() != Some(lock_token.trim()) {
            return Err(AutomationError::InvalidJobState {
                job_id: key.to_owned(),
                status: "lease token mismatch".to_owned(),
            });
        }
        Ok(job)
    }
}

fn apply_failure(job: &mut Job, error: &str, now_unix: i64, backoff: RetryBackoff) {
    job.last_error = error.trim().to_owned();
    job.locked_unix = None;
    job.lock_token = None;
    job.updated_unix = now_unix;
    let bounded = RetryBackoff {
        max_attempts: job.max_attempts,
        ..backoff
    };
    match bounded.next_attempt_unix(now_unix, job.attempts) {
        Some(next_unix) => {
            job.status = JobStatus::Queued;
            job.available_unix = next_unix;
        }
        None => {
            job.status = JobStatus::Failed;
            job.completed_unix = Some(now_unix);
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{JobKind, JobPriority, JobQueue, JobQueueConfig, JobStatus};
    use crate::automation::{AutomationError, RetryBackoff};

    /// Risk: unbounded queues or broken priority/FIFO ordering can starve critical work or
    /// exhaust memory under backlog.
    #[test]
    fn enforces_capacity_priority_and_fifo_order() {
        let config = JobQueueConfig {
            capacity: 3,
            default_max_attempts: 2,
            backoff: RetryBackoff::new(10, 60, 2).unwrap(),
        };
        let mut q = JobQueue::new(config).unwrap();
        q.enqueue(
            "j1".into(),
            JobKind::ActionRun,
            JobPriority::Normal,
            json!({}),
            None,
            100,
        )
        .unwrap();
        q.enqueue(
            "j2".into(),
            JobKind::ActionRun,
            JobPriority::Normal,
            json!({}),
            None,
            100,
        )
        .unwrap();
        q.enqueue(
            "j3".into(),
            JobKind::ActionRun,
            JobPriority::High,
            json!({}),
            None,
            100,
        )
        .unwrap();

        assert_eq!(
            q.enqueue(
                "j4".into(),
                JobKind::ActionRun,
                JobPriority::Critical,
                json!({}),
                None,
                100
            )
            .unwrap_err(),
            AutomationError::QueueFull(3)
        );
        assert_eq!(q.claim_next(100, "t1").unwrap().unwrap().id, "j3");
        assert_eq!(q.claim_next(100, "t2").unwrap().unwrap().id, "j1");
        assert_eq!(q.claim_next(100, "t3").unwrap().unwrap().id, "j2");
        q.complete("j3", "t1", 101).unwrap();
        assert_eq!(q.get("j3").unwrap().status, JobStatus::Succeeded);
        assert_eq!(q.active_len(), 2);
    }

    /// Risk: stale workers overwriting state, missing retry backoff, or cancelling completed
    /// jobs breaks job reliability.
    #[test]
    fn handles_retry_backoff_max_attempts_stale_leases_and_cancellation() {
        let config = JobQueueConfig {
            capacity: 4,
            default_max_attempts: 2,
            backoff: RetryBackoff::new(10, 60, 2).unwrap(),
        };
        let mut q = JobQueue::new(config).unwrap();
        q.enqueue(
            "r1".into(),
            JobKind::WebhookDelivery,
            JobPriority::Normal,
            json!({}),
            None,
            100,
        )
        .unwrap();
        let claimed = q.claim_next(100, "tok-a").unwrap().unwrap();
        assert_eq!(claimed.attempts, 1);
        assert!(q.complete("r1", "wrong-tok", 101).is_err());

        let retried = q.fail("r1", "tok-a", "timeout", 105).unwrap();
        assert_eq!(retried.status, JobStatus::Queued);
        assert_eq!(retried.available_unix, 115);
        assert!(q.claim_next(114, "tok-b").unwrap().is_none());

        let second = q.claim_next(115, "tok-b").unwrap().unwrap();
        assert_eq!(second.attempts, 2);
        let failed = q.fail("r1", "tok-b", "still failing", 120).unwrap();
        assert_eq!(failed.status, JobStatus::Failed);
        assert!(matches!(
            q.cancel("r1", 121),
            Err(AutomationError::InvalidJobState { .. })
        ));

        q.enqueue(
            "c1".into(),
            JobKind::ScheduleRun,
            JobPriority::Low,
            json!({}),
            None,
            130,
        )
        .unwrap();
        assert_eq!(q.cancel("c1", 131).unwrap().status, JobStatus::Cancelled);
        assert_eq!(q.purge_finished(135), 2);
        assert_eq!(q.total_len(), 0);
    }
}
