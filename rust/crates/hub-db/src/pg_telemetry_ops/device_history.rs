//! Many measurements at once: one insert a minute for all devices, and averages for a chart.

use sqlx::{AssertSqlSafe, Postgres, Sqlite};

use super::{PgTelemetryOpsError, PgTelemetryOpsRepo, validate_finite};
use crate::db_pool::DbPool;

/// The average of one metric over one step.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct PgMetricAverage {
    pub metric: String,
    /// When the step began.
    pub at_unix: i64,
    pub value: f64,
}

impl PgTelemetryOpsRepo {
    /// Writes `(asset, metric, value, recorded_unix)` rows in one batch/transaction.
    pub async fn insert_metric_points(
        &self,
        points: &[(String, &'static str, f64, i64)],
    ) -> Result<(), PgTelemetryOpsError> {
        if points.is_empty() {
            return Ok(());
        }
        for (_, _, value, _) in points {
            validate_finite("value", *value)?;
        }
        match &self.pool {
            DbPool::Postgres(pool) => {
                let mut assets = Vec::with_capacity(points.len());
                let mut metrics = Vec::with_capacity(points.len());
                let mut values = Vec::with_capacity(points.len());
                let mut times = Vec::with_capacity(points.len());
                for (asset, metric, value, recorded_unix) in points {
                    assets.push(asset.as_str());
                    metrics.push(*metric);
                    values.push(*value);
                    times.push(*recorded_unix);
                }
                sqlx::query::<Postgres>(
                    "INSERT INTO metric_points (asset_id, metric, value, recorded_unix) \
                     SELECT * FROM UNNEST($1::text[], $2::text[], $3::float8[], $4::bigint[])",
                )
                .bind(assets)
                .bind(metrics)
                .bind(values)
                .bind(times)
                .execute(pool)
                .await?;
            }
            DbPool::Sqlite(pool) => {
                let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
                for (asset, metric, value, recorded_unix) in points {
                    sqlx::query::<Sqlite>(
                        "INSERT INTO metric_points (asset_id, metric, value, recorded_unix) \
                         VALUES ($1, $2, $3, $4)",
                    )
                    .bind(asset.as_str())
                    .bind(*metric)
                    .bind(*value)
                    .bind(*recorded_unix)
                    .execute(&mut *tx)
                    .await?;
                }
                tx.commit().await?;
            }
        }
        Ok(())
    }

    /// Averages of `step_secs` since `since_unix`, by metric, oldest first.
    pub async fn average_metric_points(
        &self,
        asset_id: &str,
        metrics: &[&str],
        since_unix: i64,
        step_secs: i64,
    ) -> Result<Vec<PgMetricAverage>, PgTelemetryOpsError> {
        if metrics.is_empty() {
            return Ok(Vec::new());
        }
        let step = step_secs.max(1);
        match &self.pool {
            DbPool::Postgres(pool) => {
                let rows = sqlx::query_as::<Postgres, PgMetricAverage>(
                    "SELECT metric, recorded_unix / $4 * $4 AS at_unix, AVG(value) AS value \
                     FROM metric_points \
                     WHERE asset_id = $1 AND metric = ANY($2::text[]) AND recorded_unix >= $3 \
                     GROUP BY 1, 2 ORDER BY 1, 2",
                )
                .bind(asset_id)
                .bind(metrics)
                .bind(since_unix)
                .bind(step)
                .fetch_all(pool)
                .await?;
                Ok(rows)
            }
            DbPool::Sqlite(pool) => {
                let ph: Vec<String> = (4..4 + metrics.len()).map(|i| format!("${i}")).collect();
                let sql = format!(
                    "SELECT metric, (recorded_unix / $3) * $3 AS at_unix, AVG(value) AS value \
                     FROM metric_points \
                     WHERE asset_id = $1 AND recorded_unix >= $2 AND metric IN ({}) \
                     GROUP BY 1, 2 ORDER BY 1, 2",
                    ph.join(", ")
                );
                let mut q = sqlx::query_as::<Sqlite, PgMetricAverage>(AssertSqlSafe(sql))
                    .bind(asset_id)
                    .bind(since_unix)
                    .bind(step);
                for m in metrics {
                    q = q.bind(*m);
                }
                Ok(q.fetch_all(pool).await?)
            }
        }
    }

    /// Deletes points of `metrics` recorded before `cutoff_unix`.
    pub async fn prune_metric_points(
        &self,
        metrics: &[&str],
        cutoff_unix: i64,
    ) -> Result<u64, PgTelemetryOpsError> {
        if metrics.is_empty() {
            return Ok(0);
        }
        match &self.pool {
            DbPool::Postgres(pool) => {
                let result = sqlx::query::<Postgres>(
                    "DELETE FROM metric_points WHERE recorded_unix < $1 AND metric = ANY($2::text[])",
                )
                .bind(cutoff_unix)
                .bind(metrics)
                .execute(pool)
                .await?;
                Ok(result.rows_affected())
            }
            DbPool::Sqlite(pool) => {
                let ph: Vec<String> = (2..2 + metrics.len()).map(|i| format!("${i}")).collect();
                let sql = format!(
                    "DELETE FROM metric_points WHERE recorded_unix < $1 AND metric IN ({})",
                    ph.join(", ")
                );
                let mut q = sqlx::query::<Sqlite>(AssertSqlSafe(sql)).bind(cutoff_unix);
                for m in metrics {
                    q = q.bind(*m);
                }
                Ok(q.execute(pool).await?.rows_affected())
            }
        }
    }
}
