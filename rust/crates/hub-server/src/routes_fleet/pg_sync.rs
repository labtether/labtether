//! PostgreSQL write-through persistence and startup hydration for `FleetApiState`.

use std::collections::BTreeSet;

use labtether_hub_db::pg_automation::{PgSavedActionRow, PgScheduleRow, PgWebhookRow};
use labtether_hub_db::pg_groups::{PgAssetGroupRow, PgMaintenanceWindowRow, PgTopologyEdgeRow};
use labtether_hub_db::pg_telemetry_ops::{PgServiceCatalogRow, PgUpdatePlanRow};
use labtether_hub_db::unix_now;
use serde_json::{Value, json};

use crate::http_util::ApiError;
use crate::pg_backing::PgHubRepos;

use super::FleetData;
use super::models::{
    ActionStep, GroupRecord, MaintenanceWindowRecord, SavedActionRecord, ScheduleRecord,
    ServiceRecord, TopologyEdge, UpdatePlanRecord, WebhookRecord,
};

pub(super) async fn hydrate_fleet_data(
    pg: &PgHubRepos,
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
                block_updates: w.block_power_actions,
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

    let edges = pg
        .groups
        .list_topology_edges()
        .await
        .map_err(|e| format!("hydrate topology edges: {e}"))?;
    data.edges = edges
        .into_iter()
        .enumerate()
        .map(|(i, e)| TopologyEdge {
            id: format!("edge-pg-{}", i + 1),
            source_asset_id: e.source_asset_id,
            target_asset_id: e.target_asset_id,
            relationship_type: e.relation,
            label: String::new(),
            created_unix: e.updated_unix,
        })
        .collect();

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
    data.actions.clear();
    for a in actions {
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
                last_run_unix: None,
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
            created_unix: s.created_unix,
        })
        .collect();

    let webhooks = pg
        .automation
        .list_webhooks()
        .await
        .map_err(|e| format!("hydrate webhooks: {e}"))?;
    data.webhooks = webhooks
        .into_iter()
        .map(|w| WebhookRecord {
            id: w.id,
            name: w.name,
            url: w.url,
            events: w.events,
            has_secret: !w.secret_ciphertext.is_empty(),
            enabled: w.enabled,
            created_by: w.created_by,
            created_unix: w.created_unix,
        })
        .collect();

    let plans = pg
        .telemetry_ops
        .list_update_plans()
        .await
        .map_err(|e| format!("hydrate update plans: {e}"))?;
    data.update_plans = plans
        .into_iter()
        .map(|p| UpdatePlanRecord {
            id: p.plan_id,
            name: p.name,
            targets: Vec::new(),
            scopes: p.scopes,
            notes: p.halt_reason,
            status: p.status,
            created_unix: p.created_unix,
        })
        .collect();

    data.advance_id_past_existing();
    Ok(())
}

pub(super) async fn persist_group(pg: &PgHubRepos, record: &GroupRecord) -> Result<(), ApiError> {
    pg.groups
        .upsert_group(PgAssetGroupRow {
            id: record.id.clone(),
            name: record.name.clone(),
            description: record.description.clone(),
            profile: json!({ "slug": record.slug }),
            created_unix: record.created_unix,
            updated_unix: record.updated_unix,
        })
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
            block_power_actions: window.block_actions || window.block_updates,
            created_by: "api-token".to_owned(),
            cancelled: false,
        })
        .await
        .map_err(|e| ApiError::internal(format!("persist maintenance window: {e}")))
}

pub(super) async fn persist_topology_edge(
    pg: &PgHubRepos,
    edge: &TopologyEdge,
) -> Result<(), ApiError> {
    let relation = normalize_pg_relation(&edge.relationship_type);
    pg.groups
        .upsert_topology_edge(PgTopologyEdgeRow {
            source_asset_id: edge.source_asset_id.clone(),
            target_asset_id: edge.target_asset_id.clone(),
            relation: relation.to_owned(),
            latency_ms: None,
            updated_unix: edge.created_unix,
        })
        .await
        .map_err(|e| ApiError::internal(format!("persist topology edge: {e}")))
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
            created_by: "api-token".to_owned(),
            created_unix: record.created_unix,
            updated_unix: record.created_unix,
            last_run_unix: None,
            next_run_unix: None,
            last_run_status: String::new(),
            last_error: String::new(),
            last_run_job_id: None,
        })
        .await
        .map_err(|e| ApiError::internal(format!("persist schedule: {e}")))
}

pub(super) async fn persist_webhook(
    pg: &PgHubRepos,
    record: &WebhookRecord,
    secret: &str,
) -> Result<(), ApiError> {
    pg.automation
        .upsert_webhook(&PgWebhookRow {
            id: record.id.clone(),
            name: record.name.clone(),
            url: record.url.clone(),
            secret_ciphertext: secret.to_owned(),
            events: record.events.clone(),
            allow_private: false,
            enabled: record.enabled,
            max_attempts: 5,
            created_by: record.created_by.clone(),
            created_unix: record.created_unix,
            updated_unix: record.created_unix,
            last_triggered_unix: None,
        })
        .await
        .map_err(|e| ApiError::internal(format!("persist webhook: {e}")))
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
            dry_run: true,
            created_by: "api-token".to_owned(),
            created_unix: record.created_unix,
            updated_unix: unix_now(),
            completed_unix: None,
        })
        .await
        .map_err(|e| ApiError::internal(format!("persist update plan: {e}")))
}

fn normalize_pg_relation(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "depends_on" | "depends-on" => "depends_on",
        "hosted_on" | "hosted-on" | "hosts" => "hosted_on",
        "replicates_to" | "replicates-to" => "replicates_to",
        _ => "connects_to",
    }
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
