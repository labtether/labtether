//! PostgreSQL write-through persistence and startup hydration for `FleetApiState`.

use std::collections::BTreeSet;
use std::sync::{PoisonError, RwLock};

use labtether_client_core::hub_records::UpdateTargetResult;
use labtether_hub_core::automation::{ScheduleManager, ScheduleSpec, ScheduledTask};
use labtether_hub_core::groups::{GroupManager, GroupProfile, MaintenanceWindow};
use labtether_hub_db::pg_automation::{PgSavedActionRow, PgScheduleRow};
use labtether_hub_db::pg_groups::{PgAssetGroupRow, PgMaintenanceWindowRow};
use labtether_hub_db::pg_telemetry_ops::{
    PgServiceCatalogRow, PgUpdatePlanProgress, PgUpdatePlanRow,
};
use labtether_hub_db::unix_now;
use serde_json::{Value, json};

use crate::access;
use crate::data_key::DataKey;
use crate::http_util::ApiError;
use crate::pg_backing::PgHubRepos;

use super::models::{
    ActionStep, GroupRecord, MaintenanceWindowRecord, SavedActionRecord, ScheduleRecord,
    ServiceRecord, UpdatePlanRecord,
};
use super::{FleetData, pg_webhooks};

pub(super) async fn hydrate_fleet_data(
    pg: &PgHubRepos,
    key: &DataKey,
    data: &mut FleetData,
) -> Result<(), String> {
    let groups = pg
        .groups
        .list_groups()
        .await
        .map_err(|e| format!("hydrate groups: {e}"))?;
    let windows = pg
        .groups
        .list_maintenance_windows()
        .await
        .map_err(|e| format!("hydrate maintenance windows: {e}"))?;

    data.groups.clear();
    for g in groups {
        let members = pg
            .groups
            .list_group_members(&g.id)
            .await
            .unwrap_or_default();
        let slug = g
            .profile
            .get("slug")
            .and_then(Value::as_str)
            .unwrap_or(&g.id)
            .to_owned();
        let mw: Vec<MaintenanceWindowRecord> = windows
            .iter()
            .filter(|w| w.group_id == g.id && !w.cancelled)
            .map(|w| MaintenanceWindowRecord {
                id: w.id.clone(),
                group_id: w.group_id.clone(),
                name: w.reason.clone(),
                start_unix: w.starts_unix,
                end_unix: w.ends_unix,
                suppress_alerts: w.suppress_alerts,
                block_actions: w.block_power_actions,
                block_updates: w.block_updates.unwrap_or(w.block_power_actions),
                created_unix: w.starts_unix,
            })
            .collect();
        let node_count = members.len() as u32;
        data.groups.insert(
            g.id.clone(),
            GroupRecord {
                id: g.id,
                name: g.name,
                slug,
                description: g.description,
                asset_ids: members,
                node_count,
                maintenance_windows: mw,
                created_unix: g.created_unix,
                updated_unix: g.updated_unix,
            },
        );
    }

    let services = pg
        .telemetry_ops
        .list_services()
        .await
        .map_err(|e| format!("hydrate services: {e}"))?;
    data.services = services
        .into_iter()
        .map(|s| ServiceRecord {
            id: s.service_id,
            asset_id: s.asset_id.unwrap_or(s.group_name),
            name: s.name,
            state: pg_health_to_state(&s.health_status).to_owned(),
            protocol: s.category,
            port: s.port.and_then(|p| u16::try_from(p).ok()),
            created_unix: s.created_unix,
        })
        .collect();

    let actions = pg
        .automation
        .list_saved_actions()
        .await
        .map_err(|e| format!("hydrate saved actions: {e}"))?;
    let last_runs = pg
        .automation
        .list_action_last_runs()
        .await
        .map_err(|e| format!("hydrate action runs: {e}"))?;
    data.actions.clear();
    for a in actions {
        let last = last_runs.iter().find(|run| run.id == a.id);
        let steps: Vec<ActionStep> = serde_json::from_value(a.steps).unwrap_or_default();
        let mut seen = BTreeSet::new();
        let mut targets = Vec::new();
        for s in &steps {
            if seen.insert(s.target.clone()) {
                targets.push(s.target.clone());
            }
        }
        let step_count = steps.len() as u32;
        data.actions.insert(
            a.id.clone(),
            SavedActionRecord {
                id: a.id,
                name: a.name,
                description: a.description,
                steps,
                step_count,
                targets,
                created_by: a.created_by,
                created_unix: a.created_unix,
                last_run_id: None,
                last_run_unix: last.map(|run| run.last_run_unix),
                last_run_status: last.map(|run| run.last_run_status.clone()),
                last_run_error: last.and_then(|run| run.last_run_error.clone()),
            },
        );
    }

    let schedules = pg
        .automation
        .list_schedules()
        .await
        .map_err(|e| format!("hydrate schedules: {e}"))?;
    data.schedules = schedules
        .into_iter()
        .map(|s| ScheduleRecord {
            id: s.id,
            name: s.name,
            cron_expr: s.spec_value,
            command: s.command,
            action_id: s.action_id,
            targets: s.targets,
            enabled: s.enabled,
            created_by: s.created_by,
            owner_user_id: s.owner_user_id,
            created_by_key_id: s.created_by_key_id,
            created_unix: s.created_unix,
            last_run_unix: s.last_run_unix,
            next_run_unix: None,
            last_run_status: known(s.last_run_status),
            last_error: known(s.last_error),
        })
        .collect();

    pg_webhooks::hydrate_webhooks(pg, key, data).await?;

    let plans = pg
        .telemetry_ops
        .list_update_plans()
        .await
        .map_err(|e| format!("hydrate update plans: {e}"))?;
    let progress = pg
        .telemetry_ops
        .list_update_plan_progress()
        .await
        .map_err(|e| format!("hydrate update plan results: {e}"))?;
    data.update_plans = plans
        .into_iter()
        // A row without these is a staged rollout, which has its own list.
        .filter_map(|plan| {
            let saved = progress.iter().find(|item| item.plan_id == plan.plan_id)?;
            Some(update_plan(plan, saved))
        })
        .collect();

    data.advance_id_past_existing();
    Ok(())
}

/// PostgreSQL stores "nothing yet" as an empty text.
pub(super) fn known(text: String) -> Option<String> {
    (!text.is_empty()).then_some(text)
}

fn update_plan(plan: PgUpdatePlanRow, saved: &PgUpdatePlanProgress) -> UpdatePlanRecord {
    let targets = serde_json::from_value(saved.plan_targets.clone()).ok();
    let results = serde_json::from_value(saved.plan_results.clone()).ok();
    let status = saved.plan_state.clone();
    let mut record = UpdatePlanRecord {
        id: plan.plan_id,
        name: plan.name,
        targets: targets.unwrap_or_default(),
        scopes: plan.scopes,
        notes: plan.halt_reason,
        status,
        created_unix: plan.created_unix,
        results: results.unwrap_or_default(),
    };
    if record.status == "running" {
        // The answers of the devices went to the Hub that was stopped.
        "failed".clone_into(&mut record.status);
        let unknown = |asset_id: &String| UpdateTargetResult {
            asset_id: asset_id.clone(),
            status: "failed".to_owned(),
            error: Some("The Hub restarted during this update.".to_owned()),
        };
        record.results = record.targets.iter().map(unknown).collect();
    }
    record
}

pub(super) fn add_live_group(live: &RwLock<GroupManager>, record: &GroupRecord) {
    let live = live.read().unwrap_or_else(PoisonError::into_inner);
    let created = live.create_group(
        &record.id,
        &record.name,
        &record.description,
        GroupProfile::default(),
        record.created_unix,
    );
    if let Err(err) = created {
        eprintln!("labtether-hub: group {} not loaded: {err}", record.id);
    }
    for asset_id in &record.asset_ids {
        // A name that cannot be a device id has no maintenance to look up.
        let _ = live.add_member(&record.id, asset_id);
    }
}

pub(super) fn add_live_window(live: &RwLock<GroupManager>, window: &MaintenanceWindowRecord) {
    let live = live.read().unwrap_or_else(PoisonError::into_inner);
    let created = live.create_maintenance_window(MaintenanceWindow {
        id: window.id.clone(),
        group_id: window.group_id.clone(),
        reason: window.name.clone(),
        starts_unix: window.start_unix,
        ends_unix: window.end_unix,
        suppress_alerts: window.suppress_alerts,
        block_power_actions: window.block_actions,
        created_by: String::new(),
        cancelled: false,
    });
    if let Err(err) = created {
        eprintln!("labtether-hub: maintenance {} not loaded: {err}", window.id);
    }
}

pub(super) fn fill_live_groups(live: &RwLock<GroupManager>, data: &FleetData) {
    for group in data.groups.values() {
        add_live_group(live, group);
        for window in &group.maintenance_windows {
            add_live_window(live, window);
        }
    }
}

pub(super) fn live_schedule(record: &ScheduleRecord) -> ScheduledTask {
    ScheduledTask {
        id: record.id.clone(),
        name: record.name.clone(),
        spec: ScheduleSpec::Cron(record.cron_expr.clone()),
        action_id: record.action_id.clone(),
        command: record.command.clone(),
        targets: record.targets.clone(),
        group_id: None,
        enabled: record.enabled,
        created_by: record.created_by.clone(),
        created_unix: record.created_unix,
        updated_unix: record.created_unix,
        last_run_unix: record.last_run_unix,
        next_run_unix: None,
        last_run_job_id: None,
    }
}

pub(super) fn fill_live_schedules(live: &mut ScheduleManager, data: &FleetData) {
    for record in &data.schedules {
        if let Err(err) = live.import(live_schedule(record), unix_now()) {
            eprintln!("labtether-hub: schedule {} not loaded: {err}", record.id);
        }
    }
}

pub(super) fn group_row(record: &GroupRecord) -> PgAssetGroupRow {
    PgAssetGroupRow {
        id: record.id.clone(),
        name: record.name.clone(),
        description: record.description.clone(),
        profile: json!({ "slug": record.slug }),
        created_unix: record.created_unix,
        updated_unix: record.updated_unix,
    }
}

pub(super) async fn persist_group(pg: &PgHubRepos, record: &GroupRecord) -> Result<(), ApiError> {
    pg.groups
        .upsert_group(group_row(record))
        .await
        .map_err(|e| ApiError::internal(format!("persist group: {e}")))?;
    for asset_id in &record.asset_ids {
        let _ = pg.groups.add_member(&record.id, asset_id).await;
    }
    Ok(())
}

pub(super) async fn persist_maintenance(
    pg: &PgHubRepos,
    window: &MaintenanceWindowRecord,
) -> Result<(), ApiError> {
    pg.groups
        .insert_maintenance_window(PgMaintenanceWindowRow {
            id: window.id.clone(),
            group_id: window.group_id.clone(),
            reason: window.name.clone(),
            starts_unix: window.start_unix,
            ends_unix: window.end_unix,
            suppress_alerts: window.suppress_alerts,
            block_power_actions: window.block_actions,
            block_updates: Some(window.block_updates),
            created_by: access::actor(),
            cancelled: false,
        })
        .await
        .map_err(|e| ApiError::internal(format!("persist maintenance window: {e}")))
}

pub(super) async fn persist_service(
    pg: &PgHubRepos,
    record: &ServiceRecord,
    asset_exists: bool,
) -> Result<(), ApiError> {
    pg.telemetry_ops
        .upsert_service(&PgServiceCatalogRow {
            service_id: record.id.clone(),
            name: record.name.clone(),
            category: if record.protocol.is_empty() {
                "other".to_owned()
            } else {
                record.protocol.clone()
            },
            asset_id: asset_exists.then(|| record.asset_id.clone()),
            group_name: record.asset_id.clone(),
            endpoint_url: String::new(),
            port: record.port.map(i32::from),
            health_path: String::new(),
            health_status: state_to_pg_health(&record.state).to_owned(),
            last_checked_unix: Some(record.created_unix),
            tags: Vec::new(),
            created_unix: record.created_unix,
            updated_unix: record.created_unix,
        })
        .await
        .map_err(|e| ApiError::internal(format!("persist service: {e}")))
}

pub(super) async fn persist_action(
    pg: &PgHubRepos,
    record: &SavedActionRecord,
) -> Result<(), ApiError> {
    let steps = serde_json::to_value(&record.steps)
        .map_err(|e| ApiError::internal(format!("encode action steps: {e}")))?;
    pg.automation
        .upsert_saved_action(&PgSavedActionRow {
            id: record.id.clone(),
            name: record.name.clone(),
            description: record.description.clone(),
            steps,
            created_by: record.created_by.clone(),
            created_unix: record.created_unix,
            updated_unix: record.created_unix,
        })
        .await
        .map_err(|e| ApiError::internal(format!("persist saved action: {e}")))
}

pub(super) async fn persist_schedule(
    pg: &PgHubRepos,
    record: &ScheduleRecord,
) -> Result<(), ApiError> {
    pg.automation
        .upsert_schedule(&PgScheduleRow {
            id: record.id.clone(),
            name: record.name.clone(),
            spec_kind: "cron".to_owned(),
            spec_value: record.cron_expr.clone(),
            action_id: record.action_id.clone(),
            command: record.command.clone(),
            targets: record.targets.clone(),
            group_id: None,
            enabled: record.enabled,
            created_by: record.created_by.clone(),
            owner_user_id: record.owner_user_id.clone(),
            created_by_key_id: record.created_by_key_id.clone(),
            created_unix: record.created_unix,
            updated_unix: unix_now(),
            last_run_unix: record.last_run_unix,
            next_run_unix: None,
            last_run_status: record.last_run_status.clone().unwrap_or_default(),
            last_error: record.last_error.clone().unwrap_or_default(),
            last_run_job_id: None,
        })
        .await
        .map_err(|e| ApiError::internal(format!("persist schedule: {e}")))
}

pub(super) async fn persist_update_plan(
    pg: &PgHubRepos,
    record: &UpdatePlanRecord,
) -> Result<(), ApiError> {
    let status = match record.status.as_str() {
        "running" | "succeeded" | "halted" | "failed" => record.status.as_str(),
        _ => "pending",
    };
    pg.telemetry_ops
        .upsert_update_plan(&PgUpdatePlanRow {
            plan_id: record.id.clone(),
            name: record.name.clone(),
            strategy: "rolling".to_owned(),
            batch_size: 1,
            failure_threshold: 1,
            status: status.to_owned(),
            halt_reason: record.notes.clone(),
            scopes: record.scopes.clone(),
            dry_run: false,
            created_by: access::actor(),
            created_unix: record.created_unix,
            updated_unix: unix_now(),
            completed_unix: None,
        })
        .await
        .map_err(|e| ApiError::internal(format!("persist update plan: {e}")))?;
    pg.telemetry_ops
        .set_update_plan_progress(&PgUpdatePlanProgress {
            plan_id: record.id.clone(),
            plan_state: record.status.clone(),
            plan_targets: json!(record.targets),
            plan_results: json!(record.results),
        })
        .await
        .map(|_| ())
        .map_err(|e| ApiError::internal(format!("persist update plan results: {e}")))
}

fn state_to_pg_health(state: &str) -> &'static str {
    match state.trim().to_ascii_lowercase().as_str() {
        "running" | "healthy" | "online" | "active" => "healthy",
        "degraded" => "degraded",
        "stopped" | "down" | "failed" | "offline" => "down",
        _ => "unknown",
    }
}

fn pg_health_to_state(health: &str) -> &'static str {
    match health {
        "healthy" => "running",
        "degraded" => "degraded",
        "down" => "stopped",
        _ => "unknown",
    }
}
