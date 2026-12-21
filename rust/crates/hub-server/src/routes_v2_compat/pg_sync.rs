//! PostgreSQL write-through persistence and startup hydration for `V2CompatState`.

use labtether_client_core::endpoints::{
    AuditEventSummary, HealthCheckSummary, ServiceSummary, TopologyEdgeSummary,
};
use labtether_hub_db::pg_groups::PgTopologyEdgeRow;
use labtether_hub_db::pg_telemetry_ops::{PgServiceCatalogRow, PgSyntheticCheckRow};
use labtether_hub_db::unix_now;

use crate::http_util::ApiError;
use crate::pg_backing::PgHubRepos;

use super::CompatRecords;

pub(super) async fn hydrate_compat_records(
    pg: &PgHubRepos,
    records: &mut CompatRecords,
) -> Result<(), String> {
    let edges = pg
        .groups
        .list_topology_edges()
        .await
        .map_err(|e| format!("hydrate compat edges: {e}"))?;
    records.edges = edges
        .into_iter()
        .enumerate()
        .map(|(i, e)| TopologyEdgeSummary {
            id: format!("edge-pg-{}", i + 1),
            source_asset_id: e.source_asset_id,
            target_asset_id: e.target_asset_id,
            relationship_type: e.relation,
            criticality: String::new(),
            origin: "postgres".to_owned(),
        })
        .collect();

    let services = pg
        .telemetry_ops
        .list_services()
        .await
        .map_err(|e| format!("hydrate compat web services: {e}"))?;
    records.web_services = services
        .into_iter()
        .map(|s| ServiceSummary {
            id: s.service_id,
            name: s.name,
            category: s.category,
            status: s.health_status,
            host_asset_id: s.asset_id.unwrap_or(s.group_name),
            url: (!s.endpoint_url.is_empty()).then_some(s.endpoint_url),
        })
        .collect();

    let checks = pg
        .telemetry_ops
        .list_synthetic_checks()
        .await
        .map_err(|e| format!("hydrate compat synthetic checks: {e}"))?;
    records.synthetic_checks = checks
        .into_iter()
        .map(|c| HealthCheckSummary {
            id: c.id,
            name: c.name,
            check_type: c.kind,
            target: c.target,
            interval_seconds: u32::try_from(c.interval_secs).unwrap_or(60),
            enabled: c.enabled,
            last_status: None,
            last_run_unix: None,
        })
        .collect();

    let audit = pg
        .telemetry_ops
        .list_audit_chain(500)
        .await
        .map_err(|e| format!("hydrate compat audit events: {e}"))?;
    records.audit_events = audit
        .into_iter()
        .rev()
        .map(|a| AuditEventSummary {
            id: format!("audit-{}", a.seq),
            kind: a.action,
            actor_id: Some(a.actor),
            target: (!a.target.is_empty()).then_some(a.target),
            decision: Some(a.outcome),
            timestamp_unix: a.created_unix,
        })
        .collect();

    Ok(())
}

pub(super) async fn persist_edge(
    pg: &PgHubRepos,
    edge: &TopologyEdgeSummary,
) -> Result<(), ApiError> {
    let relation = match edge.relationship_type.trim().to_ascii_lowercase().as_str() {
        "depends_on" | "depends-on" => "depends_on",
        "hosted_on" | "hosted-on" | "hosts" => "hosted_on",
        "replicates_to" | "replicates-to" => "replicates_to",
        _ => "connects_to",
    };
    pg.groups
        .upsert_topology_edge(PgTopologyEdgeRow {
            source_asset_id: edge.source_asset_id.clone(),
            target_asset_id: edge.target_asset_id.clone(),
            relation: relation.to_owned(),
            latency_ms: None,
            updated_unix: unix_now(),
        })
        .await
        .map_err(|e| ApiError::internal(format!("persist topology edge: {e}")))
}

pub(super) async fn persist_web_service(
    pg: &PgHubRepos,
    svc: &ServiceSummary,
) -> Result<(), ApiError> {
    let health = match svc.status.trim().to_ascii_lowercase().as_str() {
        "healthy" | "online" | "running" | "up" => "healthy",
        "degraded" => "degraded",
        "down" | "offline" | "stopped" => "down",
        _ => "unknown",
    };
    let now = unix_now();
    pg.telemetry_ops
        .upsert_service(&PgServiceCatalogRow {
            service_id: svc.id.clone(),
            name: svc.name.clone(),
            category: svc.category.clone(),
            asset_id: None,
            group_name: svc.host_asset_id.clone(),
            endpoint_url: svc.url.clone().unwrap_or_default(),
            port: None,
            health_path: String::new(),
            health_status: health.to_owned(),
            last_checked_unix: Some(now),
            tags: Vec::new(),
            created_unix: now,
            updated_unix: now,
        })
        .await
        .map_err(|e| ApiError::internal(format!("persist web service: {e}")))
}

pub(super) async fn persist_audit_event(
    pg: &PgHubRepos,
    ev: &AuditEventSummary,
) -> Result<(), ApiError> {
    let actor = ev.actor_id.as_deref().unwrap_or("api-token");
    let target = ev.target.as_deref().unwrap_or("");
    let decision = ev.decision.as_deref().unwrap_or("allowed");
    pg.persist_audit_entry(actor, &ev.kind, target, decision, "", ev.timestamp_unix)
        .await
        .map(|_| ())
        .map_err(|e| ApiError::internal(format!("persist audit event: {e}")))
}

pub(super) async fn persist_synthetic_check(
    pg: &PgHubRepos,
    chk: &HealthCheckSummary,
) -> Result<(), ApiError> {
    let kind = if chk.check_type.eq_ignore_ascii_case("tcp") {
        "tcp"
    } else {
        "http"
    };
    pg.telemetry_ops
        .upsert_synthetic_check(&PgSyntheticCheckRow {
            id: chk.id.clone(),
            name: chk.name.clone(),
            kind: kind.to_owned(),
            target: chk.target.clone(),
            interval_secs: i32::try_from(chk.interval_seconds).unwrap_or(60).max(1),
            timeout_ms: 5_000,
            enabled: chk.enabled,
        })
        .await
        .map_err(|e| ApiError::internal(format!("persist synthetic check: {e}")))
}
