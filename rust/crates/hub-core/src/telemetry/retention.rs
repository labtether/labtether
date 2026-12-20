//! Retention window validation, cutoff calculation, and deterministic pruning.

use serde::{Deserialize, Serialize};

use super::TelemetryError;
use super::logs::LogBuffer;
use super::metrics::TelemetryStore;
use super::synthetic::SyntheticRegistry;

/// Seconds in one hour.
pub const SECS_PER_HOUR: i64 = 3_600;

/// Seconds in one day.
pub const SECS_PER_DAY: i64 = 86_400;

/// Minimum allowed audit retention window (30 days) so the audit trail cannot be shortened away.
pub const MIN_AUDIT_RETENTION_SECS: i64 = 30 * SECS_PER_DAY;

/// Retention windows per domain expressed in whole seconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct RetentionPolicy {
    pub telemetry_secs: i64,
    pub logs_secs: i64,
    pub synthetic_secs: i64,
    pub audit_secs: i64,
}

impl Default for RetentionPolicy {
    fn default() -> Self {
        Self {
            telemetry_secs: 14 * SECS_PER_DAY,
            logs_secs: 7 * SECS_PER_DAY,
            synthetic_secs: 30 * SECS_PER_DAY,
            audit_secs: 180 * SECS_PER_DAY,
        }
    }
}

/// Exclusive upper-bound Unix timestamps for deleting expired rows (`ts < cutoff`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct RetentionCutoffs {
    pub telemetry_before_unix: i64,
    pub logs_before_unix: i64,
    pub synthetic_before_unix: i64,
    pub audit_before_unix: i64,
}

/// Summary of rows pruned during a single retention cycle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PruneSummary {
    pub cutoffs: RetentionCutoffs,
    pub telemetry_deleted: usize,
    pub logs_deleted: usize,
    pub synthetic_deleted: usize,
}

impl PruneSummary {
    pub const fn total_deleted(self) -> usize {
        self.telemetry_deleted + self.logs_deleted + self.synthetic_deleted
    }
}

impl RetentionPolicy {
    /// Rejects non-positive windows and audit retention shorter than [`MIN_AUDIT_RETENTION_SECS`].
    pub fn validate(&self) -> Result<(), TelemetryError> {
        for (name, secs) in [
            ("telemetry_secs", self.telemetry_secs),
            ("logs_secs", self.logs_secs),
            ("synthetic_secs", self.synthetic_secs),
            ("audit_secs", self.audit_secs),
        ] {
            if secs <= 0 {
                return Err(TelemetryError::InvalidRetention(format!(
                    "{name} must be positive"
                )));
            }
        }
        if self.audit_secs < MIN_AUDIT_RETENTION_SECS {
            return Err(TelemetryError::InvalidRetention(format!(
                "audit_secs must be at least {MIN_AUDIT_RETENTION_SECS} seconds (30 days)"
            )));
        }
        Ok(())
    }

    /// Computes exact cutoff timestamps for rows strictly older than each domain window.
    pub fn cutoffs(&self, now_unix: i64) -> Result<RetentionCutoffs, TelemetryError> {
        self.validate()?;
        Ok(RetentionCutoffs {
            telemetry_before_unix: now_unix.saturating_sub(self.telemetry_secs),
            logs_before_unix: now_unix.saturating_sub(self.logs_secs),
            synthetic_before_unix: now_unix.saturating_sub(self.synthetic_secs),
            audit_before_unix: now_unix.saturating_sub(self.audit_secs),
        })
    }

    /// Deterministically prunes expired telemetry, logs, and synthetic results at `now_unix`.
    pub fn prune(
        &self,
        now_unix: i64,
        telemetry: &mut TelemetryStore,
        logs: &mut LogBuffer,
        synthetic: &mut SyntheticRegistry,
    ) -> Result<PruneSummary, TelemetryError> {
        let cutoffs = self.cutoffs(now_unix)?;
        let telemetry_deleted = telemetry.prune_before(cutoffs.telemetry_before_unix);
        let logs_deleted = logs.prune_before(cutoffs.logs_before_unix);
        let synthetic_deleted = synthetic.prune_before(cutoffs.synthetic_before_unix);
        Ok(PruneSummary {
            cutoffs,
            telemetry_deleted,
            logs_deleted,
            synthetic_deleted,
        })
    }
}
