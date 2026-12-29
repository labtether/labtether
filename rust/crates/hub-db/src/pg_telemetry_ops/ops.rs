//! Persistence methods for `service_catalog`, `update_plans`, `power_requests`,
//! and `runtime_settings` (migration 0008).

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::types::Json;

use super::{PgTelemetryOpsError, PgTelemetryOpsRepo, validate_one_of};

const SERVICE_HEALTH_STATUSES: &[&str] = &["healthy", "degraded", "down", "unknown"];
const UPDATE_STRATEGIES: &[&str] = &["canary", "rolling", "all_at_once"];
const UPDATE_PLAN_STATUSES: &[&str] = &["pending", "running", "succeeded", "halted", "failed"];
const POWER_ACTIONS: &[&str] = &["wake", "reboot", "shutdown"];
const POWER_STATUSES: &[&str] = &["allowed", "blocked", "dispatched", "succeeded", "failed"];
const SETTING_VALUE_TYPES: &[&str] = &["integer", "boolean", "string", "duration_seconds"];
const SETTING_SOURCES: &[&str] = &["ui", "env", "default"];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PgServiceCatalogRow {
    pub service_id: String,
    pub name: String,
    pub category: String,
    pub asset_id: Option<String>,
    pub group_name: String,
    pub endpoint_url: String,
    pub port: Option<i32>,
    pub health_path: String,
    pub health_status: String,
    pub last_checked_unix: Option<i64>,
    pub tags: Vec<String>,
    pub created_unix: i64,
    pub updated_unix: i64,
}

#[derive(sqlx::FromRow)]
struct RawServiceCatalogRow {
    service_id: String,
    name: String,
    category: String,
    asset_id: Option<String>,
    group_name: String,
    endpoint_url: String,
    port: Option<i32>,
    health_path: String,
    health_status: String,
    last_checked_unix: Option<i64>,
    tags: Json<Vec<String>>,
    created_unix: i64,
    updated_unix: i64,
}

impl From<RawServiceCatalogRow> for PgServiceCatalogRow {
    fn from(row: RawServiceCatalogRow) -> Self {
        Self {
            service_id: row.service_id,
            name: row.name,
            category: row.category,
            asset_id: row.asset_id,
            group_name: row.group_name,
            endpoint_url: row.endpoint_url,
            port: row.port,
            health_path: row.health_path,
            health_status: row.health_status,
            last_checked_unix: row.last_checked_unix,
            tags: row.tags.0,
            created_unix: row.created_unix,
            updated_unix: row.updated_unix,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PgUpdatePlanRow {
    pub plan_id: String,
    pub name: String,
    pub strategy: String,
    pub batch_size: i32,
    pub failure_threshold: i32,
    pub status: String,
    pub halt_reason: String,
    pub scopes: Vec<String>,
    pub dry_run: bool,
    pub created_by: String,
    pub created_unix: i64,
    pub updated_unix: i64,
    pub completed_unix: Option<i64>,
}

#[derive(sqlx::FromRow)]
struct RawUpdatePlanRow {
    plan_id: String,
    name: String,
    strategy: String,
    batch_size: i32,
    failure_threshold: i32,
    status: String,
    halt_reason: String,
    scopes: Json<Vec<String>>,
    dry_run: bool,
    created_by: String,
    created_unix: i64,
    updated_unix: i64,
    completed_unix: Option<i64>,
}

impl From<RawUpdatePlanRow> for PgUpdatePlanRow {
    fn from(row: RawUpdatePlanRow) -> Self {
        Self {
            plan_id: row.plan_id,
            name: row.name,
            strategy: row.strategy,
            batch_size: row.batch_size,
            failure_threshold: row.failure_threshold,
            status: row.status,
            halt_reason: row.halt_reason,
            scopes: row.scopes.0,
            dry_run: row.dry_run,
            created_by: row.created_by,
            created_unix: row.created_unix,
            updated_unix: row.updated_unix,
            completed_unix: row.completed_unix,
        }
    }
}

/// What an update plan covers and how each device did.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct PgUpdatePlanProgress {
    pub plan_id: String,
    pub plan_state: String,
    pub plan_targets: Value,
    pub plan_results: Value,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, sqlx::FromRow)]
pub struct PgPowerRequestRow {
    pub request_id: String,
    pub asset_id: String,
    pub action: String,
    pub status: String,
    pub actor_id: String,
    pub reason: String,
    pub mac_address: Option<String>,
    pub created_unix: i64,
    pub updated_unix: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PgRuntimeSettingRow {
    pub setting_key: String,
    pub value_type: String,
    pub value_json: Value,
    pub source: String,
    pub updated_by: String,
    pub updated_unix: i64,
}

#[derive(sqlx::FromRow)]
struct RawRuntimeSettingRow {
    setting_key: String,
    value_type: String,
    value_json: Json<Value>,
    source: String,
    updated_by: String,
    updated_unix: i64,
}

impl From<RawRuntimeSettingRow> for PgRuntimeSettingRow {
    fn from(row: RawRuntimeSettingRow) -> Self {
        Self {
            setting_key: row.setting_key,
            value_type: row.value_type,
            value_json: row.value_json.0,
            source: row.source,
            updated_by: row.updated_by,
            updated_unix: row.updated_unix,
        }
    }
}

impl PgTelemetryOpsRepo {
    /// Inserts or updates a cataloged service. Existing `created_unix` is preserved on update.
    pub async fn upsert_service(
        &self,
        service: &PgServiceCatalogRow,
    ) -> Result<(), PgTelemetryOpsError> {
        if let Some(port) = service.port
            && !(1..=65535).contains(&port)
        {
            return Err(PgTelemetryOpsError::InvalidInput {
                field: "port",
                reason: "must be between 1 and 65535".to_owned(),
            });
        }
        validate_one_of(
            "health_status",
            &service.health_status,
            SERVICE_HEALTH_STATUSES,
        )?;
        crate::dispatch_pool!(&self.pool, |pool| {
            sqlx::query(
                "INSERT INTO service_catalog ( \
                     service_id, name, category, asset_id, group_name, endpoint_url, port, \
                     health_path, health_status, last_checked_unix, tags, created_unix, updated_unix \
                 ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13) \
                 ON CONFLICT (service_id) DO UPDATE SET \
                     name = EXCLUDED.name, \
                     category = EXCLUDED.category, \
                     asset_id = EXCLUDED.asset_id, \
                     group_name = EXCLUDED.group_name, \
                     endpoint_url = EXCLUDED.endpoint_url, \
                     port = EXCLUDED.port, \
                     health_path = EXCLUDED.health_path, \
                     health_status = EXCLUDED.health_status, \
                     last_checked_unix = EXCLUDED.last_checked_unix, \
                     tags = EXCLUDED.tags, \
                     updated_unix = EXCLUDED.updated_unix",
            )
            .bind(&service.service_id)
            .bind(&service.name)
            .bind(&service.category)
            .bind(&service.asset_id)
            .bind(&service.group_name)
            .bind(&service.endpoint_url)
            .bind(service.port)
            .bind(&service.health_path)
            .bind(&service.health_status)
            .bind(service.last_checked_unix)
            .bind(Json(&service.tags))
            .bind(service.created_unix)
            .bind(service.updated_unix)
            .execute(pool)
            .await
            .map(|_| ())
        })?;
        Ok(())
    }

    /// Lists all cataloged services ordered by `service_id`.
    pub async fn list_services(&self) -> Result<Vec<PgServiceCatalogRow>, PgTelemetryOpsError> {
        let rows = crate::dispatch_pool!(&self.pool, |pool| {
            sqlx::query_as::<_, RawServiceCatalogRow>(
                "SELECT \
                     service_id, name, category, asset_id, group_name, endpoint_url, port, \
                     health_path, health_status, last_checked_unix, tags, created_unix, updated_unix \
                 FROM service_catalog \
                 ORDER BY service_id ASC",
            )
            .fetch_all(pool)
            .await
        })?;
        Ok(rows.into_iter().map(PgServiceCatalogRow::from).collect())
    }

    /// Inserts or updates a staged update rollout plan. Existing `created_unix` is preserved on update.
    pub async fn upsert_update_plan(
        &self,
        plan: &PgUpdatePlanRow,
    ) -> Result<(), PgTelemetryOpsError> {
        validate_one_of("strategy", &plan.strategy, UPDATE_STRATEGIES)?;
        validate_one_of("status", &plan.status, UPDATE_PLAN_STATUSES)?;
        if plan.batch_size < 1 {
            return Err(PgTelemetryOpsError::InvalidInput {
                field: "batch_size",
                reason: "must be at least 1".to_owned(),
            });
        }
        if plan.failure_threshold < 1 {
            return Err(PgTelemetryOpsError::InvalidInput {
                field: "failure_threshold",
                reason: "must be at least 1".to_owned(),
            });
        }
        crate::dispatch_pool!(&self.pool, |pool| {
            sqlx::query(
                "INSERT INTO update_plans ( \
                     plan_id, name, strategy, batch_size, failure_threshold, status, halt_reason, \
                     scopes, dry_run, created_by, created_unix, updated_unix, completed_unix \
                 ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13) \
                 ON CONFLICT (plan_id) DO UPDATE SET \
                     name = EXCLUDED.name, \
                     strategy = EXCLUDED.strategy, \
                     batch_size = EXCLUDED.batch_size, \
                     failure_threshold = EXCLUDED.failure_threshold, \
                     status = EXCLUDED.status, \
                     halt_reason = EXCLUDED.halt_reason, \
                     scopes = EXCLUDED.scopes, \
                     dry_run = EXCLUDED.dry_run, \
                     created_by = EXCLUDED.created_by, \
                     updated_unix = EXCLUDED.updated_unix, \
                     completed_unix = EXCLUDED.completed_unix",
            )
            .bind(&plan.plan_id)
            .bind(&plan.name)
            .bind(&plan.strategy)
            .bind(plan.batch_size)
            .bind(plan.failure_threshold)
            .bind(&plan.status)
            .bind(&plan.halt_reason)
            .bind(Json(&plan.scopes))
            .bind(plan.dry_run)
            .bind(&plan.created_by)
            .bind(plan.created_unix)
            .bind(plan.updated_unix)
            .bind(plan.completed_unix)
            .execute(pool)
            .await
            .map(|_| ())
        })?;
        Ok(())
    }

    /// Lists all staged update plans ordered newest first.
    pub async fn list_update_plans(&self) -> Result<Vec<PgUpdatePlanRow>, PgTelemetryOpsError> {
        let rows = crate::dispatch_pool!(&self.pool, |pool| {
            sqlx::query_as::<_, RawUpdatePlanRow>(
                "SELECT \
                     plan_id, name, strategy, batch_size, failure_threshold, status, halt_reason, \
                     scopes, dry_run, created_by, created_unix, updated_unix, completed_unix \
                 FROM update_plans \
                 ORDER BY created_unix DESC, plan_id ASC",
            )
            .fetch_all(pool)
            .await
        })?;
        Ok(rows.into_iter().map(PgUpdatePlanRow::from).collect())
    }

    /// Stores the state, devices and results of an existing update plan.
    pub async fn set_update_plan_progress(
        &self,
        progress: &PgUpdatePlanProgress,
    ) -> Result<bool, PgTelemetryOpsError> {
        let affected = crate::dispatch_pool!(&self.pool, |pool| {
            sqlx::query(
                "UPDATE update_plans \
                 SET plan_state = $2, plan_targets = $3, plan_results = $4 \
                 WHERE plan_id = $1",
            )
            .bind(&progress.plan_id)
            .bind(&progress.plan_state)
            .bind(&progress.plan_targets)
            .bind(&progress.plan_results)
            .execute(pool)
            .await
            .map(|r| r.rows_affected())
        })?;
        Ok(affected > 0)
    }

    /// Lists the progress of every update plan that has any.
    pub async fn list_update_plan_progress(
        &self,
    ) -> Result<Vec<PgUpdatePlanProgress>, PgTelemetryOpsError> {
        let rows = crate::dispatch_pool!(&self.pool, |pool| {
            sqlx::query_as::<_, PgUpdatePlanProgress>(
                "SELECT plan_id, plan_state, plan_targets, plan_results \
                 FROM update_plans \
                 WHERE plan_state IS NOT NULL AND plan_targets IS NOT NULL \
                     AND plan_results IS NOT NULL",
            )
            .fetch_all(pool)
            .await
        })?;
        Ok(rows)
    }

    /// Deletes an update plan by `plan_id`. Returns `true` if a row was removed.
    pub async fn delete_update_plan(&self, plan_id: &str) -> Result<bool, PgTelemetryOpsError> {
        let affected = crate::dispatch_pool!(&self.pool, |pool| {
            sqlx::query("DELETE FROM update_plans WHERE plan_id = $1")
                .bind(plan_id)
                .execute(pool)
                .await
                .map(|r| r.rows_affected())
        })?;
        Ok(affected > 0)
    }

    /// Lists power action audit rows, optionally filtered by `asset_id`.
    pub async fn list_power_requests(
        &self,
        asset_id: Option<&str>,
    ) -> Result<Vec<PgPowerRequestRow>, PgTelemetryOpsError> {
        let rows = match asset_id {
            Some(id) => crate::dispatch_pool!(&self.pool, |pool| {
                sqlx::query_as::<_, PgPowerRequestRow>(
                    "SELECT \
                         request_id, asset_id, action, status, actor_id, reason, mac_address, \
                         created_unix, updated_unix \
                     FROM power_requests \
                     WHERE asset_id = $1 \
                     ORDER BY created_unix DESC, request_id ASC",
                )
                .bind(id)
                .fetch_all(pool)
                .await
            })?,
            None => crate::dispatch_pool!(&self.pool, |pool| {
                sqlx::query_as::<_, PgPowerRequestRow>(
                    "SELECT \
                         request_id, asset_id, action, status, actor_id, reason, mac_address, \
                         created_unix, updated_unix \
                     FROM power_requests \
                     ORDER BY created_unix DESC, request_id ASC",
                )
                .fetch_all(pool)
                .await
            })?,
        };
        Ok(rows)
    }

    /// Inserts a power action audit row. `asset_id` is not FK-constrained so offline records stay valid.
    pub async fn insert_power_request(
        &self,
        request: &PgPowerRequestRow,
    ) -> Result<(), PgTelemetryOpsError> {
        validate_one_of("action", &request.action, POWER_ACTIONS)?;
        validate_one_of("status", &request.status, POWER_STATUSES)?;
        crate::dispatch_pool!(&self.pool, |pool| {
            sqlx::query(
                "INSERT INTO power_requests ( \
                     request_id, asset_id, action, status, actor_id, reason, mac_address, \
                     created_unix, updated_unix \
                 ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
            )
            .bind(&request.request_id)
            .bind(&request.asset_id)
            .bind(&request.action)
            .bind(&request.status)
            .bind(&request.actor_id)
            .bind(&request.reason)
            .bind(&request.mac_address)
            .bind(request.created_unix)
            .bind(request.updated_unix)
            .execute(pool)
            .await
            .map(|_| ())
        })?;
        Ok(())
    }

    /// Inserts or updates a runtime setting entry.
    pub async fn upsert_runtime_setting(
        &self,
        setting: &PgRuntimeSettingRow,
    ) -> Result<(), PgTelemetryOpsError> {
        validate_one_of("value_type", &setting.value_type, SETTING_VALUE_TYPES)?;
        validate_one_of("source", &setting.source, SETTING_SOURCES)?;
        crate::dispatch_pool!(&self.pool, |pool| {
            sqlx::query(
                "INSERT INTO runtime_settings ( \
                     setting_key, value_type, value_json, source, updated_by, updated_unix \
                 ) VALUES ($1, $2, $3, $4, $5, $6) \
                 ON CONFLICT (setting_key) DO UPDATE SET \
                     value_type = EXCLUDED.value_type, \
                     value_json = EXCLUDED.value_json, \
                     source = EXCLUDED.source, \
                     updated_by = EXCLUDED.updated_by, \
                     updated_unix = EXCLUDED.updated_unix",
            )
            .bind(&setting.setting_key)
            .bind(&setting.value_type)
            .bind(Json(&setting.value_json))
            .bind(&setting.source)
            .bind(&setting.updated_by)
            .bind(setting.updated_unix)
            .execute(pool)
            .await
            .map(|_| ())
        })?;
        Ok(())
    }

    /// Lists all runtime settings ordered by `setting_key`.
    pub async fn list_runtime_settings(
        &self,
    ) -> Result<Vec<PgRuntimeSettingRow>, PgTelemetryOpsError> {
        let rows = crate::dispatch_pool!(&self.pool, |pool| {
            sqlx::query_as::<_, RawRuntimeSettingRow>(
                "SELECT setting_key, value_type, value_json, source, updated_by, updated_unix \
                 FROM runtime_settings \
                 ORDER BY setting_key ASC",
            )
            .fetch_all(pool)
            .await
        })?;
        Ok(rows.into_iter().map(PgRuntimeSettingRow::from).collect())
    }
}
