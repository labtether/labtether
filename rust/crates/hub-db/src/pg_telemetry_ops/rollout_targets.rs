//! The devices of a staged rollout and how each one did (`update_targets`, migration 0008).

use sqlx::Postgres;

use super::{PgTelemetryOpsError, PgTelemetryOpsRepo, validate_one_of};

const TARGET_STATES: &[&str] = &["pending", "running", "succeeded", "failed", "skipped"];

#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct PgUpdateTargetRow {
    pub plan_id: String,
    pub asset_id: String,
    pub stage_index: i32,
    pub state: String,
    pub summary: String,
    pub updated_unix: i64,
}

impl PgTelemetryOpsRepo {
    /// Stores the devices of an existing rollout. A device that the Hub does not have is left
    /// out, because it cannot come back later either.
    pub async fn save_update_targets(
        &self,
        plan_id: &str,
        targets: &[PgUpdateTargetRow],
    ) -> Result<(), PgTelemetryOpsError> {
        for target in targets {
            validate_one_of("state", &target.state, TARGET_STATES)?;
        }
        let texts = |pick: fn(&PgUpdateTargetRow) -> &String| -> Vec<String> {
            targets.iter().map(|target| pick(target).clone()).collect()
        };
        let stages: Vec<i32> = targets.iter().map(|target| target.stage_index).collect();
        let times: Vec<i64> = targets.iter().map(|target| target.updated_unix).collect();
        sqlx::query::<Postgres>(
            "INSERT INTO update_targets \
                 (plan_id, asset_id, stage_index, state, summary, updated_unix) \
             SELECT $1, t.asset_id, t.stage_index, t.state, t.summary, t.updated_unix \
             FROM UNNEST($2::TEXT[], $3::INTEGER[], $4::TEXT[], $5::TEXT[], $6::BIGINT[]) \
                 AS t(asset_id, stage_index, state, summary, updated_unix) \
             JOIN assets ON assets.asset_id = t.asset_id \
             ON CONFLICT (plan_id, asset_id) DO UPDATE SET \
                 stage_index = EXCLUDED.stage_index, \
                 state = EXCLUDED.state, \
                 summary = EXCLUDED.summary, \
                 updated_unix = EXCLUDED.updated_unix",
        )
        .bind(plan_id)
        .bind(texts(|target| &target.asset_id))
        .bind(stages)
        .bind(texts(|target| &target.state))
        .bind(texts(|target| &target.summary))
        .bind(times)
        .execute(self.pool())
        .await?;
        Ok(())
    }

    /// The devices of every rollout, in the order in which they are updated.
    pub async fn list_update_targets(&self) -> Result<Vec<PgUpdateTargetRow>, PgTelemetryOpsError> {
        let rows = sqlx::query_as::<Postgres, PgUpdateTargetRow>(
            "SELECT plan_id, asset_id, stage_index, state, summary, updated_unix \
             FROM update_targets \
             ORDER BY plan_id, stage_index, asset_id",
        )
        .fetch_all(self.pool())
        .await?;
        Ok(rows)
    }
}
