//! PostgreSQL repositories for telemetry, logs, synthetic checks, audit chain, and operations.

mod device_history;
mod ops;
mod rollout_targets;
mod telemetry;

use std::fmt;

use sqlx::PgPool;
use thiserror::Error;

pub use device_history::PgMetricAverage;
pub use ops::{
    PgPowerRequestRow, PgRuntimeSettingRow, PgServiceCatalogRow, PgUpdatePlanProgress,
    PgUpdatePlanRow,
};
pub use rollout_targets::PgUpdateTargetRow;
pub use telemetry::{
    PgAuditChainRow, PgLogEntryRow, PgMetricPointRow, PgSyntheticCheckRow, PgSyntheticResultRow,
};

#[derive(Debug, Error)]
pub enum PgTelemetryOpsError {
    #[error("invalid field {field}: {reason}")]
    InvalidInput { field: &'static str, reason: String },
    #[error("database query failed: {0}")]
    Database(#[from] sqlx::Error),
}

/// PostgreSQL repository for tables defined in migrations 0007 and 0008.
#[derive(Clone)]
pub struct PgTelemetryOpsRepo {
    pool: PgPool,
}

impl fmt::Debug for PgTelemetryOpsRepo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PgTelemetryOpsRepo")
            .field("pool_size", &self.pool.size())
            .finish()
    }
}

impl PgTelemetryOpsRepo {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    pub fn pool(&self) -> &PgPool {
        &self.pool
    }
}

pub(crate) fn validate_limit(limit: i64) -> Result<(), PgTelemetryOpsError> {
    if limit < 0 {
        return Err(PgTelemetryOpsError::InvalidInput {
            field: "limit",
            reason: "must be non-negative".to_owned(),
        });
    }
    Ok(())
}

pub(crate) fn validate_finite(field: &'static str, value: f64) -> Result<(), PgTelemetryOpsError> {
    if !value.is_finite() {
        return Err(PgTelemetryOpsError::InvalidInput {
            field,
            reason: "must be finite".to_owned(),
        });
    }
    Ok(())
}

pub(crate) fn validate_one_of(
    field: &'static str,
    value: &str,
    allowed: &[&str],
) -> Result<(), PgTelemetryOpsError> {
    if !allowed.contains(&value) {
        return Err(PgTelemetryOpsError::InvalidInput {
            field,
            reason: format!("expected one of {}", allowed.join(", ")),
        });
    }
    Ok(())
}

pub(crate) fn validate_sha256_hex(
    field: &'static str,
    value: &str,
) -> Result<(), PgTelemetryOpsError> {
    let valid = value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte));
    if !valid {
        return Err(PgTelemetryOpsError::InvalidInput {
            field,
            reason: "must be 64 lowercase hexadecimal characters".to_owned(),
        });
    }
    Ok(())
}
