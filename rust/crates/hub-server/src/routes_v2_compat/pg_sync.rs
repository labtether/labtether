//! PostgreSQL write-through persistence and startup hydration for `V2CompatState`.

use labtether_client_core::endpoints::{HealthCheckSummary, ServiceSummary};
use labtether_hub_db::pg_telemetry_ops::{PgServiceCatalogRow, PgSyntheticCheckRow};
use labtether_hub_db::unix_now;

use crate::http_util::ApiError;
use crate::pg_backing::PgHubRepos;
use crate::routes_admin::highest_suffix;

use super::{CheckResult, CompatRecords};

pub(super) async fn hydrate_compat_records(
    pg: &PgHubRepos,
    records: &mut CompatRecords,
) -> Result<(), String> {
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
    let results = pg
        .telemetry_ops
        .list_latest_synthetic_results()
        .await
        .map_err(|e| format!("hydrate health check results: {e}"))?;
    records.check_results = results
        .into_iter()
        .map(|row| {
            #[allow(clippy::cast_possible_truncation)]
            let latency_ms = row.latency_ms.map(|ms| ms.round() as i64);
            let result = CheckResult {
                up: row.ok,
                latency_ms,
                error: (!row.status_detail.is_empty()).then_some(row.status_detail),
                checked_unix: row.checked_unix,
            };
            (row.check_id, result)
        })
        .collect();

    // New ids continue after the stored ones, so an id is never used twice.
    let services = records.web_services.iter().map(|item| item.id.as_str());
    let checks = records.synthetic_checks.iter().map(|item| item.id.as_str());
    records.next_id = highest_suffix(services.chain(checks));
    Ok(())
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
