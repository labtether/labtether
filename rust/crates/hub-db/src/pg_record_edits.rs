//! Changes and removals of webhooks, services, health checks and connections that a person made.

use sqlx::types::Json;

use crate::pg_automation::PgAutomationRepo;
use crate::pg_groups::{PgGroupsRepo, PgTopologyEdgeRow};
use crate::pg_telemetry_ops::{PgTelemetryOpsError, PgTelemetryOpsRepo};
use crate::store::StoreError;

/// What a person can change of a webhook.
#[derive(Clone)]
pub struct PgWebhookEdit<'a> {
    pub id: &'a str,
    pub name: &'a str,
    pub url: &'a str,
    pub events: &'a [String],
    /// The new encrypted secret. `None` keeps the one that is stored.
    pub secret_ciphertext: Option<&'a str>,
    pub now_unix: i64,
}

impl PgAutomationRepo {
    /// Changes a webhook and nothing that a delivery writes. Returns `false` when it is gone.
    pub async fn edit_webhook(&self, edit: &PgWebhookEdit<'_>) -> Result<bool, StoreError> {
        let affected = crate::dispatch_pool!(self.pool(), |pool| {
            sqlx::query(
                "UPDATE webhooks SET name = $2, url = $3, events = $4, \
                     secret_ciphertext = COALESCE($5, secret_ciphertext), updated_unix = $6 \
                 WHERE id = $1",
            )
            .bind(edit.id)
            .bind(edit.name)
            .bind(edit.url)
            .bind(Json(edit.events))
            .bind(edit.secret_ciphertext)
            .bind(edit.now_unix)
            .execute(pool)
            .await
            .map(|r| r.rows_affected())
        })?;
        Ok(affected > 0)
    }
}

impl PgTelemetryOpsRepo {
    pub async fn delete_service(&self, id: &str) -> Result<bool, PgTelemetryOpsError> {
        let affected = crate::dispatch_pool!(self.pool(), |pool| {
            sqlx::query("DELETE FROM service_catalog WHERE service_id = $1")
                .bind(id)
                .execute(pool)
                .await
                .map(|r| r.rows_affected())
        })?;
        Ok(affected > 0)
    }

    /// Deletes a health check together with its results.
    pub async fn delete_synthetic_check(&self, id: &str) -> Result<bool, PgTelemetryOpsError> {
        let affected = crate::dispatch_pool!(self.pool(), |pool| {
            sqlx::query("DELETE FROM synthetic_checks WHERE id = $1")
                .bind(id)
                .execute(pool)
                .await
                .map(|r| r.rows_affected())
        })?;
        Ok(affected > 0)
    }

    /// Deletes the results of a check, because they are about another target.
    pub async fn forget_synthetic_results(&self, id: &str) -> Result<(), PgTelemetryOpsError> {
        crate::dispatch_pool!(self.pool(), |pool| {
            sqlx::query("DELETE FROM synthetic_results WHERE check_id = $1")
                .bind(id)
                .execute(pool)
                .await
                .map(|_| ())
        })?;
        Ok(())
    }
}

impl PgGroupsRepo {
    /// Puts `new` in the place of `old`, or changes nothing.
    pub async fn replace_topology_edge(
        &self,
        old: &PgTopologyEdgeRow,
        new: &PgTopologyEdgeRow,
    ) -> Result<(), StoreError> {
        crate::dispatch_tx!(self.pool(), |tx| {
            sqlx::query(
                "DELETE FROM topology_edges \
                 WHERE source_asset_id = $1 AND target_asset_id = $2 AND relation = $3",
            )
            .bind(&old.source_asset_id)
            .bind(&old.target_asset_id)
            .bind(&old.relation)
            .execute(&mut *tx)
            .await?;
            sqlx::query(
                "INSERT INTO topology_edges \
                 (source_asset_id, target_asset_id, relation, latency_ms, updated_unix) \
                 VALUES ($1, $2, $3, $4, $5)",
            )
            .bind(&new.source_asset_id)
            .bind(&new.target_asset_id)
            .bind(&new.relation)
            .bind(new.latency_ms)
            .bind(new.updated_unix)
            .execute(&mut *tx)
            .await?;
            tx.commit().await?;
            Ok(())
        })
    }
}
