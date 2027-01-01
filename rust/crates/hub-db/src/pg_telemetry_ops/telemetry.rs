//! Persistence methods for `metric_points`, `log_entries`, `synthetic_checks`,
//! `synthetic_results`, and `audit_chain` (migration 0007).

use serde::{Deserialize, Serialize};
use sqlx::QueryBuilder;

use super::{
    PgTelemetryOpsError, PgTelemetryOpsRepo, validate_finite, validate_limit, validate_one_of,
    validate_sha256_hex,
};

const LOG_LEVELS: &[&str] = &["trace", "debug", "info", "warn", "error"];
const SYNTHETIC_KINDS: &[&str] = &["http", "tcp"];

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, sqlx::FromRow)]
pub struct PgMetricPointRow {
    pub id: i64,
    pub asset_id: String,
    pub metric: String,
    pub value: f64,
    pub recorded_unix: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, sqlx::FromRow)]
pub struct PgLogEntryRow {
    pub id: i64,
    pub asset_id: String,
    pub source: String,
    pub level: String,
    pub message: String,
    pub recorded_unix: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, sqlx::FromRow)]
pub struct PgSyntheticCheckRow {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub target: String,
    pub interval_secs: i32,
    pub timeout_ms: i32,
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, sqlx::FromRow)]
pub struct PgSyntheticResultRow {
    pub id: i64,
    pub check_id: String,
    pub ok: bool,
    pub latency_ms: Option<f64>,
    pub status_detail: String,
    pub checked_unix: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, sqlx::FromRow)]
pub struct PgAuditChainRow {
    pub seq: i64,
    pub actor: String,
    pub action: String,
    pub target: String,
    pub outcome: String,
    pub detail: String,
    pub created_unix: i64,
    pub prev_hash: String,
    pub entry_hash: String,
}

impl PgTelemetryOpsRepo {
    /// Inserts one finite metric sample and returns the persisted row with its assigned `id`.
    pub async fn insert_metric_point(
        &self,
        asset_id: &str,
        metric: &str,
        value: f64,
        recorded_unix: i64,
    ) -> Result<PgMetricPointRow, PgTelemetryOpsError> {
        validate_finite("value", value)?;
        let row = crate::dispatch_pool!(&self.pool, |pool| {
            sqlx::query_as::<_, PgMetricPointRow>(
                "INSERT INTO metric_points (asset_id, metric, value, recorded_unix) \
                 VALUES ($1, $2, $3, $4) \
                 RETURNING id, asset_id, metric, value, recorded_unix",
            )
            .bind(asset_id)
            .bind(metric)
            .bind(value)
            .bind(recorded_unix)
            .fetch_one(pool)
            .await
        })?;
        Ok(row)
    }

    /// Queries metric samples for an asset and metric recorded at or after `since_unix`.
    pub async fn query_metric_points(
        &self,
        asset_id: &str,
        metric: &str,
        since_unix: i64,
        limit: i64,
    ) -> Result<Vec<PgMetricPointRow>, PgTelemetryOpsError> {
        validate_limit(limit)?;
        let rows = crate::dispatch_pool!(&self.pool, |pool| {
            sqlx::query_as::<_, PgMetricPointRow>(
                "SELECT id, asset_id, metric, value, recorded_unix \
                 FROM metric_points \
                 WHERE asset_id = $1 AND metric = $2 AND recorded_unix >= $3 \
                 ORDER BY recorded_unix DESC, id DESC \
                 LIMIT $4",
            )
            .bind(asset_id)
            .bind(metric)
            .bind(since_unix)
            .bind(limit)
            .fetch_all(pool)
            .await
        })?;
        Ok(rows)
    }

    /// Deletes metric samples recorded strictly before `cutoff_unix` and returns the row count.
    pub async fn prune_metrics_before(&self, cutoff_unix: i64) -> Result<u64, PgTelemetryOpsError> {
        let affected = crate::dispatch_pool!(&self.pool, |pool| {
            sqlx::query("DELETE FROM metric_points WHERE recorded_unix < $1")
                .bind(cutoff_unix)
                .execute(pool)
                .await
                .map(|r| r.rows_affected())
        })?;
        Ok(affected)
    }

    /// Inserts log entries with one statement: all of them or none. Each gets an `id` of its own.
    pub async fn insert_log_entries(
        &self,
        entries: &[PgLogEntryRow],
    ) -> Result<(), PgTelemetryOpsError> {
        for entry in entries {
            validate_one_of("level", &entry.level, LOG_LEVELS)?;
        }
        if entries.is_empty() {
            return Ok(());
        }
        crate::dispatch_pool!(&self.pool, |pool| {
            let mut insert = QueryBuilder::new(
                "INSERT INTO log_entries (asset_id, source, level, message, recorded_unix) ",
            );
            insert.push_values(entries, |mut row, entry| {
                row.push_bind(&entry.asset_id)
                    .push_bind(&entry.source)
                    .push_bind(&entry.level)
                    .push_bind(&entry.message)
                    .push_bind(entry.recorded_unix);
            });
            insert.build().execute(pool).await.map(|_| ())
        })?;
        Ok(())
    }

    /// Queries log entries with optional exact `asset_id` and `level` filters, newest first.
    pub async fn query_logs(
        &self,
        asset_id: Option<&str>,
        level: Option<&str>,
        limit: i64,
    ) -> Result<Vec<PgLogEntryRow>, PgTelemetryOpsError> {
        validate_limit(limit)?;
        let rows = match (asset_id, level) {
            (Some(a), Some(l)) => crate::dispatch_pool!(&self.pool, |pool| {
                sqlx::query_as::<_, PgLogEntryRow>(
                    "SELECT id, asset_id, source, level, message, recorded_unix \
                     FROM log_entries WHERE asset_id = $1 AND level = $2 \
                     ORDER BY recorded_unix DESC, id DESC LIMIT $3",
                )
                .bind(a)
                .bind(l)
                .bind(limit)
                .fetch_all(pool)
                .await
            })?,
            (Some(a), None) => crate::dispatch_pool!(&self.pool, |pool| {
                sqlx::query_as::<_, PgLogEntryRow>(
                    "SELECT id, asset_id, source, level, message, recorded_unix \
                     FROM log_entries WHERE asset_id = $1 \
                     ORDER BY recorded_unix DESC, id DESC LIMIT $2",
                )
                .bind(a)
                .bind(limit)
                .fetch_all(pool)
                .await
            })?,
            (None, Some(l)) => crate::dispatch_pool!(&self.pool, |pool| {
                sqlx::query_as::<_, PgLogEntryRow>(
                    "SELECT id, asset_id, source, level, message, recorded_unix \
                     FROM log_entries WHERE level = $1 \
                     ORDER BY recorded_unix DESC, id DESC LIMIT $2",
                )
                .bind(l)
                .bind(limit)
                .fetch_all(pool)
                .await
            })?,
            (None, None) => crate::dispatch_pool!(&self.pool, |pool| {
                sqlx::query_as::<_, PgLogEntryRow>(
                    "SELECT id, asset_id, source, level, message, recorded_unix \
                     FROM log_entries ORDER BY recorded_unix DESC, id DESC LIMIT $1",
                )
                .bind(limit)
                .fetch_all(pool)
                .await
            })?,
        };
        Ok(rows)
    }

    /// Deletes log entries recorded strictly before `cutoff_unix` and returns the row count.
    pub async fn prune_logs_before(&self, cutoff_unix: i64) -> Result<u64, PgTelemetryOpsError> {
        let affected = crate::dispatch_pool!(&self.pool, |pool| {
            sqlx::query("DELETE FROM log_entries WHERE recorded_unix < $1")
                .bind(cutoff_unix)
                .execute(pool)
                .await
                .map(|r| r.rows_affected())
        })?;
        Ok(affected)
    }

    /// Inserts or updates a synthetic probe definition.
    pub async fn upsert_synthetic_check(
        &self,
        check: &PgSyntheticCheckRow,
    ) -> Result<(), PgTelemetryOpsError> {
        validate_one_of("kind", &check.kind, SYNTHETIC_KINDS)?;
        if check.interval_secs <= 0 {
            return Err(PgTelemetryOpsError::InvalidInput {
                field: "interval_secs",
                reason: "must be greater than zero".to_owned(),
            });
        }
        if check.timeout_ms <= 0 {
            return Err(PgTelemetryOpsError::InvalidInput {
                field: "timeout_ms",
                reason: "must be greater than zero".to_owned(),
            });
        }
        crate::dispatch_pool!(&self.pool, |pool| {
            sqlx::query(
                "INSERT INTO synthetic_checks (id, name, kind, target, interval_secs, timeout_ms, enabled) \
                 VALUES ($1, $2, $3, $4, $5, $6, $7) \
                 ON CONFLICT (id) DO UPDATE SET \
                     name = EXCLUDED.name, \
                     kind = EXCLUDED.kind, \
                     target = EXCLUDED.target, \
                     interval_secs = EXCLUDED.interval_secs, \
                     timeout_ms = EXCLUDED.timeout_ms, \
                     enabled = EXCLUDED.enabled",
            )
            .bind(&check.id)
            .bind(&check.name)
            .bind(&check.kind)
            .bind(&check.target)
            .bind(check.interval_secs)
            .bind(check.timeout_ms)
            .bind(check.enabled)
            .execute(pool)
            .await
            .map(|_| ())
        })?;
        Ok(())
    }

    /// Inserts one synthetic probe execution result for an existing check.
    pub async fn insert_synthetic_result(
        &self,
        check_id: &str,
        ok: bool,
        latency_ms: Option<f64>,
        status_detail: &str,
        checked_unix: i64,
    ) -> Result<PgSyntheticResultRow, PgTelemetryOpsError> {
        if let Some(ms) = latency_ms {
            validate_finite("latency_ms", ms)?;
            if ms < 0.0 {
                return Err(PgTelemetryOpsError::InvalidInput {
                    field: "latency_ms",
                    reason: "must be non-negative".to_owned(),
                });
            }
        }
        let row = crate::dispatch_pool!(&self.pool, |pool| {
            sqlx::query_as::<_, PgSyntheticResultRow>(
                "INSERT INTO synthetic_results (check_id, ok, latency_ms, status_detail, checked_unix) \
                 VALUES ($1, $2, $3, $4, $5) \
                 RETURNING id, check_id, ok, latency_ms, status_detail, checked_unix",
            )
            .bind(check_id)
            .bind(ok)
            .bind(latency_ms)
            .bind(status_detail)
            .bind(checked_unix)
            .fetch_one(pool)
            .await
        })?;
        Ok(row)
    }

    /// Returns the newest stored result of every synthetic check.
    pub async fn list_latest_synthetic_results(
        &self,
    ) -> Result<Vec<PgSyntheticResultRow>, PgTelemetryOpsError> {
        let rows = crate::dispatch_pool!(&self.pool, |pool| {
            sqlx::query_as::<_, PgSyntheticResultRow>(
                "WITH ranked AS ( \
                     SELECT id, check_id, ok, latency_ms, status_detail, checked_unix, \
                         ROW_NUMBER() OVER ( \
                             PARTITION BY check_id ORDER BY checked_unix DESC, id DESC \
                         ) AS rn \
                     FROM synthetic_results \
                 ) \
                 SELECT id, check_id, ok, latency_ms, status_detail, checked_unix \
                 FROM ranked \
                 WHERE rn = 1 \
                 ORDER BY check_id ASC",
            )
            .fetch_all(pool)
            .await
        })?;
        Ok(rows)
    }

    /// Lists all synthetic probe definitions ordered by `id`.
    pub async fn list_synthetic_checks(
        &self,
    ) -> Result<Vec<PgSyntheticCheckRow>, PgTelemetryOpsError> {
        let rows = crate::dispatch_pool!(&self.pool, |pool| {
            sqlx::query_as::<_, PgSyntheticCheckRow>(
                "SELECT id, name, kind, target, interval_secs, timeout_ms, enabled \
                 FROM synthetic_checks \
                 ORDER BY id ASC",
            )
            .fetch_all(pool)
            .await
        })?;
        Ok(rows)
    }

    /// Appends one hash-chained audit entry using caller-computed lowercase SHA-256 hex digests.
    #[allow(clippy::too_many_arguments)]
    pub async fn append_audit_chain(
        &self,
        actor: &str,
        action: &str,
        target: &str,
        outcome: &str,
        detail: &str,
        created_unix: i64,
        prev_hash: &str,
        entry_hash: &str,
    ) -> Result<PgAuditChainRow, PgTelemetryOpsError> {
        validate_sha256_hex("prev_hash", prev_hash)?;
        validate_sha256_hex("entry_hash", entry_hash)?;
        let row = crate::dispatch_pool!(&self.pool, |pool| {
            sqlx::query_as::<_, PgAuditChainRow>(
                "INSERT INTO audit_chain \
                     (actor, action, target, outcome, detail, created_unix, prev_hash, entry_hash) \
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8) \
                 RETURNING seq, actor, action, target, outcome, detail, created_unix, prev_hash, entry_hash",
            )
            .bind(actor)
            .bind(action)
            .bind(target)
            .bind(outcome)
            .bind(detail)
            .bind(created_unix)
            .bind(prev_hash)
            .bind(entry_hash)
            .fetch_one(pool)
            .await
        })?;
        Ok(row)
    }

    /// Lists audit chain entries ordered newest first by `seq`.
    pub async fn list_audit_chain(
        &self,
        limit: i64,
    ) -> Result<Vec<PgAuditChainRow>, PgTelemetryOpsError> {
        validate_limit(limit)?;
        let rows = crate::dispatch_pool!(&self.pool, |pool| {
            sqlx::query_as::<_, PgAuditChainRow>(
                "SELECT seq, actor, action, target, outcome, detail, created_unix, prev_hash, entry_hash \
                 FROM audit_chain \
                 ORDER BY seq DESC \
                 LIMIT $1",
            )
            .bind(limit)
            .fetch_all(pool)
            .await
        })?;
        Ok(rows)
    }
}
