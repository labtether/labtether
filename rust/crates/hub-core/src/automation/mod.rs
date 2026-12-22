//! Automation domain logic: command policy, saved actions, schedules, webhooks, and job queue.

mod command_policy;
mod job_queue;
mod saved_actions;
mod schedules;
mod webhook_signing;
mod webhooks;

use labtether_protocol::cron::CronError;
use thiserror::Error;

pub use command_policy::{
    CommandPolicy, CommandPolicyRule, ValidatedCommand, parse_argv, quote_argv,
};
pub use job_queue::{Job, JobKind, JobPriority, JobQueue, JobQueueConfig, JobStatus};
pub use saved_actions::{
    ActionExecutionRequest, ActionRegistry, ActionStep, CreateActionRequest, MAX_ACTIONS_PER_ACTOR,
    SavedAction, ValidatedActionStep,
};
pub use schedules::{
    CreateScheduleRequest, MAX_SCHEDULES_GLOBAL, MAX_SCHEDULES_PER_ACTOR, ScheduleClaim,
    ScheduleManager, ScheduleSpec, ScheduledTask, execution_job_id,
};
pub use webhook_signing::{RetryBackoff, WebhookDelivery, WebhookDeliveryStatus, WebhookSigner};
pub use webhooks::{WebhookEndpoint, WebhookPolicy, validate_resolved_ip, validate_webhook_url};

#[derive(Debug, Error, PartialEq, Eq)]
pub enum AutomationError {
    #[error("invalid command: {0}")]
    InvalidCommand(String),
    #[error("command rejected by policy: {0}")]
    CommandDenied(String),
    #[error("invalid saved action: {0}")]
    InvalidAction(String),
    #[error("saved action not found: {0}")]
    ActionNotFound(String),
    #[error("capacity exceeded: {0}")]
    CapacityExceeded(String),
    #[error("invalid schedule: {0}")]
    InvalidSchedule(String),
    #[error(transparent)]
    InvalidCron(#[from] CronError),
    #[error("schedule not found: {0}")]
    ScheduleNotFound(String),
    #[error("invalid webhook: {0}")]
    InvalidWebhook(String),
    #[error("webhook signature verification failed")]
    InvalidSignature,
    #[error("job queue full (capacity {0})")]
    QueueFull(usize),
    #[error("job not found: {0}")]
    JobNotFound(String),
    #[error("invalid job state transition for {job_id}: {status}")]
    InvalidJobState { job_id: String, status: String },
    #[error("invalid job configuration: {0}")]
    InvalidJob(String),
    #[error("duplicate identifier: {0}")]
    DuplicateId(String),
}
