//! Many measurements at once: one insert a minute for all devices, and averages for a chart.

use sqlx::Postgres;

use super::{PgTelemetryOpsError, PgTelemetryOpsRepo, validate_finite};

/// The average of one metric over one step.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct PgMetricAverage {
    pub metric: String,
    /// When the step began.
    pub at_unix: i64,
    pub value: f64,
}

impl PgTelemetryOpsRepo {
    /// Writes `(asset, metric, value, recorded_unix)` rows in one statement.
    pub async fn insert_metric_points(
        &self,
        points: &[(String, &'static str, f64, i64)],
    ) -> Result<(), PgTelemetryOpsError> {
        if points.is_empty() {
            return Ok(());
        }
        let mut assets = Vec::with_capacity(points.len());
        let mut metrics = Vec::with_capacity(points.len());
        let mut values = Vec::with_capacity(points.len());
        let mut times = Vec::with_capacity(points.len());
        for (asset, metric, value, recorded_unix) in points {
            validate_finite("value", *value)?;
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
        .execute(&self.pool)
        .await?;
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
        let rows = sqlx::query_as::<Postgres, PgMetricAverage>(
            "SELECT metric, recorded_unix / $4 * $4 AS at_unix, AVG(value) AS value \
             FROM metric_points \
             WHERE asset_id = $1 AND metric = ANY($2::text[]) AND recorded_unix >= $3 \
             GROUP BY 1, 2 ORDER BY 1, 2",
        )
        .bind(asset_id)
        .bind(metrics)
        .bind(since_unix)
        .bind(step_secs.max(1))
        .fetch_all(&self.pool)
        .await?;
        Ok(rows)
    }

    /// Deletes points of `metrics` recorded before `cutoff_unix`.
    pub async fn prune_metric_points(
        &self,
        metrics: &[&str],
        cutoff_unix: i64,
    ) -> Result<u64, PgTelemetryOpsError> {
        let result = sqlx::query::<Postgres>(
            "DELETE FROM metric_points WHERE recorded_unix < $1 AND metric = ANY($2::text[])",
        )
        .bind(cutoff_unix)
        .bind(metrics)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected())
    }
}
