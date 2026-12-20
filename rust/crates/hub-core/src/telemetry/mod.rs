//! Telemetry rollups, structured logs, synthetic checks, retention pruning, and audit chaining.

mod audit;
mod logs;
mod metrics;
mod retention;
mod synthetic;

#[cfg(test)]
mod tests;

use thiserror::Error;

pub use audit::{
    AuditChain, AuditEntry, AuditFilter, GENESIS_PREV_HASH, NewAuditEntry, compute_audit_entry_hash,
};
pub use logs::{
    DEFAULT_LOG_CAPACITY, LogBuffer, LogEntry, LogFilter, LogLevel, MAX_LOG_ASSET_ID_BYTES,
    MAX_LOG_MESSAGE_BYTES, MAX_LOG_SOURCE_BYTES,
};
pub use metrics::{
    DEFAULT_POINTS_PER_ASSET, MAX_METRIC_IDENTITY_BYTES, MAX_METRIC_NAME_BYTES, MetricPoint,
    RollupStats, TelemetryStore, TelemetryWindow,
};
pub use retention::{
    MIN_AUDIT_RETENTION_SECS, PruneSummary, RetentionCutoffs, RetentionPolicy, SECS_PER_DAY,
    SECS_PER_HOUR,
};
pub use synthetic::{
    DEFAULT_RESULTS_PER_CHECK, SyntheticCheck, SyntheticKind, SyntheticRegistry, SyntheticResult,
    SyntheticStats,
};

/// Errors returned by telemetry, log, synthetic, retention, and audit-chain operations.
#[derive(Debug, Clone, Error, PartialEq, Eq)]
pub enum TelemetryError {
    #[error("metric value must be finite")]
    NonFiniteMetricValue,
    #[error("invalid metric field: {0}")]
    InvalidMetric(&'static str),
    #[error("unknown telemetry window: {0}")]
    InvalidWindow(String),
    #[error("invalid log entry: {0}")]
    InvalidLog(&'static str),
    #[error("invalid synthetic check: {0}")]
    InvalidSynthetic(&'static str),
    #[error("synthetic check not found: {0}")]
    SyntheticCheckNotFound(String),
    #[error("synthetic latency must be finite and non-negative")]
    InvalidLatency,
    #[error("invalid retention policy: {0}")]
    InvalidRetention(String),
    #[error("invalid audit entry: {0}")]
    InvalidAudit(&'static str),
    #[error("audit chain integrity error at seq {seq}: {reason}")]
    AuditIntegrity { seq: u64, reason: String },
}
