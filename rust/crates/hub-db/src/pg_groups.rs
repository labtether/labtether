//! Repository for asset groups, memberships, maintenance windows, failover policies,
//! and topology edges defined in `0004_groups_topology.sql` (PostgreSQL or SQLite).

use std::fmt;

use sqlx::types::Json;
use sqlx::{Postgres, Sqlite};

use crate::db_pool::DbPool;
use crate::pg_groups_rows::{DbAssetGroupRow, DbFailoverPolicyRow};
pub use crate::pg_groups_rows::{
    PgAssetGroupRow, PgFailoverPolicyRow, PgGroupEdit, PgMaintenanceWindowRow, PgSavedTargets,
    PgTopologyEdgeRow,
};
use crate::store::StoreError;

/// Persistence repository for groups, maintenance windows, failover policies, and topology edges.
#[derive(Clone)]
pub struct PgGroupsRepo {
    pool: DbPool,
}

impl fmt::Debug for PgGroupsRepo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PgGroupsRepo")
            .field("pool", &self.pool)
            .finish()
    }
}

macro_rules! write_targets_tx {
    ($tx:expr, $targets:expr) => {
        for (update, rows) in [
            (
                "UPDATE schedules SET targets = $2 WHERE id = $1",
                &$targets.schedule_targets,
            ),
            (
                "UPDATE saved_actions SET steps = $2 WHERE id = $1",
                &$targets.action_steps,
            ),
            (
                "UPDATE update_plans SET plan_targets = $2 WHERE plan_id = $1",
                &$targets.plan_targets,
            ),
        ] {
            for (id, value) in rows {
                sqlx::query(update)
                    .bind(id)
                    .bind(Json(value))
                    .execute(&mut *$tx)
                    .await?;
            }
        }
    };
}
pub(crate) use write_targets_tx;

impl PgGroupsRepo {
    pub fn new(pool: impl Into<DbPool>) -> Self {
        Self { pool: pool.into() }
    }

    pub fn pool(&self) -> &DbPool {
        &self.pool
    }

    /// Inserts or updates a group by `id`, preserving `created_unix` on update.
    pub async fn upsert_group(&self, group: PgAssetGroupRow) -> Result<(), StoreError> {
        crate::dispatch_pool!(&self.pool, |pool| {
            sqlx::query(
                "INSERT INTO asset_groups (id, name, description, profile, created_unix, updated_unix) \
                 VALUES ($1, $2, $3, $4, $5, $6) \
                 ON CONFLICT (id) DO UPDATE SET \
                     name = EXCLUDED.name, \
                     description = EXCLUDED.description, \
                     profile = EXCLUDED.profile, \
                     updated_unix = EXCLUDED.updated_unix",
            )
            .bind(&group.id)
            .bind(&group.name)
            .bind(&group.description)
            .bind(Json(&group.profile))
            .bind(group.created_unix)
            .bind(group.updated_unix)
            .execute(pool)
            .await
            .map(|_| ())
        })?;
        Ok(())
    }

    pub async fn list_groups(&self) -> Result<Vec<PgAssetGroupRow>, StoreError> {
        let rows = crate::dispatch_pool!(&self.pool, |pool| {
            sqlx::query_as::<_, DbAssetGroupRow>(
                "SELECT id, name, description, profile, created_unix, updated_unix \
                 FROM asset_groups \
                 ORDER BY id ASC",
            )
            .fetch_all(pool)
            .await
        })?;
        Ok(rows.into_iter().map(PgAssetGroupRow::from).collect())
    }

    /// Changes a group and what names it, or nothing at all.
    pub async fn edit_group(&self, edit: &PgGroupEdit) -> Result<(), StoreError> {
        let group = &edit.group;
        match &self.pool {
            DbPool::Postgres(pool) => {
                let mut tx = pool.begin().await?;
                sqlx::query::<Postgres>(
                    "UPDATE asset_groups \
                     SET name = $2, description = $3, profile = $4, updated_unix = $5 \
                     WHERE id = $1",
                )
                .bind(&group.id)
                .bind(&group.name)
                .bind(&group.description)
                .bind(Json(&group.profile))
                .bind(group.updated_unix)
                .execute(&mut *tx)
                .await?;
                if let Some(members) = &edit.members {
                    sqlx::query::<Postgres>(
                        "DELETE FROM asset_group_members WHERE group_id = $1 AND asset_id <> ALL($2)",
                    )
                    .bind(&group.id)
                    .bind(members)
                    .execute(&mut *tx)
                    .await?;
                    sqlx::query::<Postgres>(
                        "INSERT INTO asset_group_members (group_id, asset_id) \
                         SELECT $1, unnest($2::text[]) \
                         ON CONFLICT (group_id, asset_id) DO NOTHING",
                    )
                    .bind(&group.id)
                    .bind(members)
                    .execute(&mut *tx)
                    .await?;
                }
                write_targets_tx!(tx, edit.targets);
                tx.commit().await?;
            }
            DbPool::Sqlite(pool) => {
                let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
                sqlx::query::<Sqlite>(
                    "UPDATE asset_groups \
                     SET name = $2, description = $3, profile = $4, updated_unix = $5 \
                     WHERE id = $1",
                )
                .bind(&group.id)
                .bind(&group.name)
                .bind(&group.description)
                .bind(Json(&group.profile))
                .bind(group.updated_unix)
                .execute(&mut *tx)
                .await?;
                if let Some(members) = &edit.members {
                    sqlx::query::<Sqlite>("DELETE FROM asset_group_members WHERE group_id = $1")
                        .bind(&group.id)
                        .execute(&mut *tx)
                        .await?;
                    for member in members {
                        sqlx::query::<Sqlite>(
                            "INSERT INTO asset_group_members (group_id, asset_id) \
                             VALUES ($1, $2) \
                             ON CONFLICT (group_id, asset_id) DO NOTHING",
                        )
                        .bind(&group.id)
                        .bind(member.as_str())
                        .execute(&mut *tx)
                        .await?;
                    }
                }
                write_targets_tx!(tx, edit.targets);
                tx.commit().await?;
            }
        }
        Ok(())
    }

    /// Changes all of these targets, or none.
    pub async fn save_targets(&self, targets: &PgSavedTargets) -> Result<(), StoreError> {
        crate::dispatch_tx!(&self.pool, |tx| {
            write_targets_tx!(tx, targets);
            tx.commit().await?;
            Ok(())
        })
    }

    /// Deletes a group by `id`; memberships, maintenance windows, and failover policies cascade.
    pub async fn delete_group(&self, group_id: &str) -> Result<bool, StoreError> {
        let affected = crate::dispatch_pool!(&self.pool, |pool| {
            sqlx::query("DELETE FROM asset_groups WHERE id = $1")
                .bind(group_id)
                .execute(pool)
                .await
                .map(|r| r.rows_affected())
        })?;
        Ok(affected > 0)
    }

    /// Adds an asset to a group; duplicate membership is ignored.
    pub async fn add_member(&self, group_id: &str, asset_id: &str) -> Result<(), StoreError> {
        crate::dispatch_pool!(&self.pool, |pool| {
            sqlx::query(
                "INSERT INTO asset_group_members (group_id, asset_id) \
                 VALUES ($1, $2) \
                 ON CONFLICT (group_id, asset_id) DO NOTHING",
            )
            .bind(group_id)
            .bind(asset_id)
            .execute(pool)
            .await
            .map(|_| ())
        })?;
        Ok(())
    }

    pub async fn remove_member(&self, group_id: &str, asset_id: &str) -> Result<bool, StoreError> {
        let affected = crate::dispatch_pool!(&self.pool, |pool| {
            sqlx::query(
                "DELETE FROM asset_group_members \
                 WHERE group_id = $1 AND asset_id = $2",
            )
            .bind(group_id)
            .bind(asset_id)
            .execute(pool)
            .await
            .map(|r| r.rows_affected())
        })?;
        Ok(affected > 0)
    }

    pub async fn list_group_members(&self, group_id: &str) -> Result<Vec<String>, StoreError> {
        let members = crate::dispatch_pool!(&self.pool, |pool| {
            sqlx::query_scalar::<_, String>(
                "SELECT asset_id \
                 FROM asset_group_members \
                 WHERE group_id = $1 \
                 ORDER BY asset_id ASC",
            )
            .bind(group_id)
            .fetch_all(pool)
            .await
        })?;
        Ok(members)
    }

    pub async fn insert_maintenance_window(
        &self,
        window: PgMaintenanceWindowRow,
    ) -> Result<(), StoreError> {
        crate::dispatch_pool!(&self.pool, |pool| {
            sqlx::query(
                "INSERT INTO maintenance_windows ( \
                     id, group_id, reason, starts_unix, ends_unix, \
                     suppress_alerts, block_power_actions, block_updates, created_by, cancelled \
                 ) \
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)",
            )
            .bind(&window.id)
            .bind(&window.group_id)
            .bind(&window.reason)
            .bind(window.starts_unix)
            .bind(window.ends_unix)
            .bind(window.suppress_alerts)
            .bind(window.block_power_actions)
            .bind(window.block_updates)
            .bind(&window.created_by)
            .bind(window.cancelled)
            .execute(pool)
            .await
            .map(|_| ())
        })?;
        Ok(())
    }

    /// Lists all maintenance windows ordered by start time and id.
    pub async fn list_maintenance_windows(
        &self,
    ) -> Result<Vec<PgMaintenanceWindowRow>, StoreError> {
        let rows = crate::dispatch_pool!(&self.pool, |pool| {
            sqlx::query_as::<_, PgMaintenanceWindowRow>(
                "SELECT \
                     id, group_id, reason, starts_unix, ends_unix, \
                     suppress_alerts, block_power_actions, block_updates, created_by, cancelled \
                 FROM maintenance_windows \
                 ORDER BY starts_unix ASC, id ASC",
            )
            .fetch_all(pool)
            .await
        })?;
        Ok(rows)
    }

    /// Marks an uncancelled maintenance window cancelled; returns `false` if missing or already cancelled.
    pub async fn cancel_maintenance_window(&self, window_id: &str) -> Result<bool, StoreError> {
        let affected = crate::dispatch_pool!(&self.pool, |pool| {
            sqlx::query(
                "UPDATE maintenance_windows SET cancelled = TRUE WHERE id = $1 AND NOT cancelled",
            )
            .bind(window_id)
            .execute(pool)
            .await
            .map(|r| r.rows_affected())
        })?;
        Ok(affected > 0)
    }

    /// Lists uncancelled maintenance windows active at `now_unix` (`[starts_unix, ends_unix)`)
    /// across all groups containing `asset_id`.
    pub async fn list_active_maintenance_for_asset(
        &self,
        asset_id: &str,
        now_unix: i64,
    ) -> Result<Vec<PgMaintenanceWindowRow>, StoreError> {
        let rows = crate::dispatch_pool!(&self.pool, |pool| {
            sqlx::query_as::<_, PgMaintenanceWindowRow>(
                "SELECT \
                     mw.id, mw.group_id, mw.reason, mw.starts_unix, mw.ends_unix, \
                     mw.suppress_alerts, mw.block_power_actions, mw.block_updates, \
                     mw.created_by, mw.cancelled \
                 FROM maintenance_windows mw \
                 INNER JOIN asset_group_members agm ON agm.group_id = mw.group_id \
                 WHERE agm.asset_id = $1 \
                     AND NOT mw.cancelled \
                     AND mw.starts_unix <= $2 \
                     AND mw.ends_unix > $2 \
                 ORDER BY mw.starts_unix ASC, mw.id ASC",
            )
            .bind(asset_id)
            .bind(now_unix)
            .fetch_all(pool)
            .await
        })?;
        Ok(rows)
    }

    /// Replaces the failover policy for `policy.group_id` atomically.
    pub async fn upsert_failover_policy(
        &self,
        policy: PgFailoverPolicyRow,
    ) -> Result<(), StoreError> {
        crate::dispatch_tx!(&self.pool, |tx| {
            sqlx::query("DELETE FROM failover_policies WHERE group_id = $2 AND id <> $1")
                .bind(&policy.id)
                .bind(&policy.group_id)
                .execute(&mut *tx)
                .await?;
            sqlx::query(
                "INSERT INTO failover_policies ( \
                     id, group_id, primary_asset_id, standby_asset_ids, health_quorum, auto_failover \
                 ) \
                 VALUES ($1, $2, $3, $4, $5, $6) \
                 ON CONFLICT (id) DO UPDATE SET \
                     group_id = EXCLUDED.group_id, \
                     primary_asset_id = EXCLUDED.primary_asset_id, \
                     standby_asset_ids = EXCLUDED.standby_asset_ids, \
                     health_quorum = EXCLUDED.health_quorum, \
                     auto_failover = EXCLUDED.auto_failover",
            )
            .bind(&policy.id)
            .bind(&policy.group_id)
            .bind(&policy.primary_asset_id)
            .bind(Json(&policy.standby_asset_ids))
            .bind(policy.health_quorum)
            .bind(policy.auto_failover)
            .execute(&mut *tx)
            .await?;
            tx.commit().await?;
            Ok(())
        })
    }

    pub async fn get_failover_policy(
        &self,
        group_id: &str,
    ) -> Result<Option<PgFailoverPolicyRow>, StoreError> {
        let row = crate::dispatch_pool!(&self.pool, |pool| {
            sqlx::query_as::<_, DbFailoverPolicyRow>(
                "SELECT \
                     id, group_id, primary_asset_id, standby_asset_ids, health_quorum, auto_failover \
                 FROM failover_policies \
                 WHERE group_id = $1 \
                 ORDER BY id ASC \
                 LIMIT 1",
            )
            .bind(group_id)
            .fetch_optional(pool)
            .await
        })?;
        Ok(row.map(PgFailoverPolicyRow::from))
    }

    pub async fn upsert_topology_edge(&self, edge: PgTopologyEdgeRow) -> Result<(), StoreError> {
        crate::dispatch_pool!(&self.pool, |pool| {
            sqlx::query(
                "INSERT INTO topology_edges ( \
                     source_asset_id, target_asset_id, relation, latency_ms, updated_unix \
                 ) \
                 VALUES ($1, $2, $3, $4, $5) \
                 ON CONFLICT (source_asset_id, target_asset_id, relation) DO UPDATE SET \
                     latency_ms = EXCLUDED.latency_ms, \
                     updated_unix = EXCLUDED.updated_unix",
            )
            .bind(&edge.source_asset_id)
            .bind(&edge.target_asset_id)
            .bind(&edge.relation)
            .bind(edge.latency_ms)
            .bind(edge.updated_unix)
            .execute(pool)
            .await
            .map(|_| ())
        })?;
        Ok(())
    }

    pub async fn delete_topology_edge(
        &self,
        source_asset_id: &str,
        target_asset_id: &str,
        relation: &str,
    ) -> Result<bool, StoreError> {
        let affected = crate::dispatch_pool!(&self.pool, |pool| {
            sqlx::query(
                "DELETE FROM topology_edges \
                 WHERE source_asset_id = $1 AND target_asset_id = $2 AND relation = $3",
            )
            .bind(source_asset_id)
            .bind(target_asset_id)
            .bind(relation)
            .execute(pool)
            .await
            .map(|r| r.rows_affected())
        })?;
        Ok(affected > 0)
    }

    pub async fn list_topology_edges(&self) -> Result<Vec<PgTopologyEdgeRow>, StoreError> {
        let rows = crate::dispatch_pool!(&self.pool, |pool| {
            sqlx::query_as::<_, PgTopologyEdgeRow>(
                "SELECT source_asset_id, target_asset_id, relation, latency_ms, updated_unix \
                 FROM topology_edges \
                 ORDER BY source_asset_id ASC, target_asset_id ASC, relation ASC",
            )
            .fetch_all(pool)
            .await
        })?;
        Ok(rows)
    }
}
