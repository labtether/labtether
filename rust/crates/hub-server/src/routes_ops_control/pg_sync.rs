//! PostgreSQL write-through persistence and startup hydration for `OpsControlState`.

use std::sync::RwLock;

use labtether_hub_core::operations::{
    PowerAction, PowerController, PowerRequest, PowerRequestStatus, RolloutStrategy,
    RuntimeSettingsStore, SettingKey, SettingSource, SettingValue, UpdatePlan, UpdatePlanStatus,
    UpdatePlanner,
};
use labtether_hub_db::pg_telemetry_ops::{PgPowerRequestRow, PgRuntimeSettingRow, PgUpdatePlanRow};
use serde_json::json;

use crate::http_util::ApiError;
use crate::pg_backing::PgHubRepos;

use super::models::SettingEntry;
use super::write_lock;

pub(super) async fn hydrate_ops_control(
    pg: &PgHubRepos,
    power: &RwLock<PowerController>,
    settings: &RwLock<RuntimeSettingsStore>,
    updates: &RwLock<UpdatePlanner>,
) -> Result<(), String> {
    let setting_rows = pg
        .telemetry_ops
        .list_runtime_settings()
        .await
        .map_err(|e| format!("hydrate runtime settings: {e}"))?;
    {
        let mut store = write_lock(settings);
        for row in setting_rows {
            let Ok(key) = SettingKey::parse(&row.setting_key) else {
                continue;
            };
            let value = match row.value_type.as_str() {
                "integer" | "duration_seconds" => {
                    row.value_json.as_i64().map(SettingValue::Integer)
                }
                "boolean" => row.value_json.as_bool().map(SettingValue::Boolean),
                _ => None,
            };
            let Some(value) = value else {
                continue;
            };
            let source = match row.source.as_str() {
                "env" => SettingSource::Env,
                "default" => SettingSource::Default,
                _ => SettingSource::Ui,
            };
            let _ = store.set(key, value, source, &row.updated_by, row.updated_unix);
        }
    }

    let power_rows = pg
        .telemetry_ops
        .list_power_requests(None)
        .await
        .map_err(|e| format!("hydrate power requests: {e}"))?;
    {
        let mut ctrl = write_lock(power);
        for row in power_rows.into_iter().rev() {
            let action = match row.action.as_str() {
                "wake" => PowerAction::Wake,
                "shutdown" => PowerAction::Shutdown,
                _ => PowerAction::Reboot,
            };
            let status = match row.status.as_str() {
                "blocked" => PowerRequestStatus::Blocked,
                "dispatched" => PowerRequestStatus::Dispatched,
                "succeeded" => PowerRequestStatus::Succeeded,
                "failed" => PowerRequestStatus::Failed,
                _ => PowerRequestStatus::Allowed,
            };
            ctrl.import_request(PowerRequest {
                request_id: row.request_id,
                asset_id: row.asset_id,
                action,
                status,
                actor_id: row.actor_id,
                reason: row.reason,
                mac_address: row.mac_address,
                created_unix: row.created_unix,
                updated_unix: row.updated_unix,
            });
        }
    }

    let plan_rows = pg
        .telemetry_ops
        .list_update_plans()
        .await
        .map_err(|e| format!("hydrate update plans: {e}"))?;
    {
        let mut planner = write_lock(updates);
        for row in plan_rows {
            let strategy = match row.strategy.as_str() {
                "canary" => RolloutStrategy::Canary,
                "all_at_once" => RolloutStrategy::AllAtOnce,
                _ => RolloutStrategy::Rolling,
            };
            let status = match row.status.as_str() {
                "running" => UpdatePlanStatus::Running,
                "succeeded" => UpdatePlanStatus::Succeeded,
                "halted" => UpdatePlanStatus::Halted,
                "failed" => UpdatePlanStatus::Failed,
                _ => UpdatePlanStatus::Pending,
            };
            planner.import_plan(UpdatePlan {
                plan_id: row.plan_id,
                name: row.name,
                strategy,
                batch_size: usize::try_from(row.batch_size).unwrap_or(1).max(1),
                failure_threshold: usize::try_from(row.failure_threshold).unwrap_or(1).max(1),
                status,
                halt_reason: row.halt_reason,
                scopes: row.scopes,
                dry_run: row.dry_run,
                created_by: row.created_by,
                targets: Vec::new(),
                created_unix: row.created_unix,
                updated_unix: row.updated_unix,
                completed_unix: row.completed_unix,
            });
        }
    }
    Ok(())
}

pub(super) async fn persist_power_request(
    pg: &PgHubRepos,
    req: &PowerRequest,
) -> Result<(), ApiError> {
    pg.telemetry_ops
        .insert_power_request(&PgPowerRequestRow {
            request_id: req.request_id.clone(),
            asset_id: req.asset_id.clone(),
            action: req.action.as_str().to_owned(),
            status: req.status.as_str().to_owned(),
            actor_id: req.actor_id.clone(),
            reason: req.reason.clone(),
            mac_address: req.mac_address.clone(),
            created_unix: req.created_unix,
            updated_unix: req.updated_unix,
        })
        .await
        .map_err(|e| ApiError::internal(format!("persist power request: {e}")))
}

pub(super) async fn persist_setting(pg: &PgHubRepos, entry: &SettingEntry) -> Result<(), ApiError> {
    let value_json = match entry.value {
        SettingValue::Integer(n) => json!(n),
        SettingValue::Boolean(b) => json!(b),
    };
    let source = match entry.source {
        SettingSource::Default => "default",
        SettingSource::Env => "env",
        SettingSource::Ui => "ui",
    };
    pg.telemetry_ops
        .upsert_runtime_setting(&PgRuntimeSettingRow {
            setting_key: entry.key.clone(),
            value_type: entry.value.value_type().to_owned(),
            value_json,
            source: source.to_owned(),
            updated_by: entry.updated_by.clone(),
            updated_unix: entry.updated_unix,
        })
        .await
        .map_err(|e| ApiError::internal(format!("persist runtime setting: {e}")))
}

pub(super) async fn persist_rollout_plan(
    pg: &PgHubRepos,
    plan: &UpdatePlan,
) -> Result<(), ApiError> {
    pg.telemetry_ops
        .upsert_update_plan(&PgUpdatePlanRow {
            plan_id: plan.plan_id.clone(),
            name: plan.name.clone(),
            strategy: plan.strategy.as_str().to_owned(),
            batch_size: i32::try_from(plan.batch_size).unwrap_or(1).max(1),
            failure_threshold: i32::try_from(plan.failure_threshold).unwrap_or(1).max(1),
            status: plan.status.as_str().to_owned(),
            halt_reason: plan.halt_reason.clone(),
            scopes: plan.scopes.clone(),
            dry_run: plan.dry_run,
            created_by: plan.created_by.clone(),
            created_unix: plan.created_unix,
            updated_unix: plan.updated_unix,
            completed_unix: plan.completed_unix,
        })
        .await
        .map_err(|e| ApiError::internal(format!("persist update plan: {e}")))
}
