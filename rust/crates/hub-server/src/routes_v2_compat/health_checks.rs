//! Health checks and what their last run found.

use axum::Json;
use axum::body::Body;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use labtether_client_core::endpoints::HealthCheckSummary;
use labtether_client_core::hub_records::HealthCheckRecord;

use super::validation::{check_opt, check_text, parse_optional_id, reject_ws_or_ctrl};
use super::{
    ApiError, MAX_FIELD_LEN, MAX_NAME_LEN, MAX_URL_LEN, V2CompatState, read_json_body,
    require_bearer, upsert_item,
};

/// What one run of a health check found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckResult {
    pub up: bool,
    pub latency_ms: Option<i64>,
    pub error: Option<String>,
    pub checked_unix: i64,
}

impl V2CompatState {
    /// Returns every health check with its newest result.
    pub fn health_checks(&self) -> Vec<HealthCheckRecord> {
        self.read_records(|records| {
            let checks = records.synthetic_checks.iter();
            checks
                .map(|check| record(check.clone(), records.check_results.get(&check.id)))
                .collect()
        })
    }

    /// Stores the newest result of a check.
    pub async fn save_check_result(&self, id: &str, result: CheckResult) -> Result<(), String> {
        let known = self.write_records(|records| {
            let known = records.synthetic_checks.iter().any(|check| check.id == id);
            if known {
                records.check_results.insert(id.to_owned(), result.clone());
            }
            known
        });
        let (true, Some(pg)) = (known, &self.pg) else {
            return Ok(());
        };
        #[allow(clippy::cast_precision_loss)]
        let latency = result.latency_ms.map(|ms| ms as f64);
        pg.telemetry_ops
            .insert_synthetic_result(
                id,
                result.up,
                latency,
                result.error.as_deref().unwrap_or_default(),
                result.checked_unix,
            )
            .await
            .map(|_| ())
            .map_err(|err| format!("persist health check result: {err}"))
    }
}

fn record(mut summary: HealthCheckSummary, result: Option<&CheckResult>) -> HealthCheckRecord {
    if let Some(result) = result {
        summary.last_status = Some(if result.up { "up" } else { "down" }.to_owned());
        summary.last_run_unix = Some(result.checked_unix);
    }
    let state = match summary.last_status.as_deref() {
        _ if !summary.enabled => "off",
        None => "not_checked",
        Some("up" | "ok" | "healthy" | "online" | "pass" | "passing" | "success") => "up",
        Some(_) => "down",
    };
    HealthCheckRecord {
        state: state.to_owned(),
        last_latency_ms: result.and_then(|result| result.latency_ms),
        last_error: result.and_then(|result| result.error.clone()),
        summary,
    }
}

pub(super) async fn list_synthetic_checks(
    State(state): State<V2CompatState>,
    headers: HeaderMap,
) -> Result<Json<Vec<HealthCheckRecord>>, ApiError> {
    require_bearer(&state, &headers)?;
    Ok(Json(state.health_checks()))
}

pub(super) async fn upsert_synthetic_check(
    State(state): State<V2CompatState>,
    headers: HeaderMap,
    body: Body,
) -> Result<(StatusCode, Json<HealthCheckRecord>), ApiError> {
    require_bearer(&state, &headers)?;
    let req: HealthCheckSummary = read_json_body(body).await?;
    let explicit_id = parse_optional_id(&req.id)?;
    let name = check_text(&req.name, "name", MAX_NAME_LEN, true)?;
    let check_type = check_text(&req.check_type, "check_type", MAX_FIELD_LEN, true)?;
    let target = check_text(&req.target, "target", MAX_URL_LEN, true)?;
    reject_ws_or_ctrl(&target, "target")?;
    if req.interval_seconds == 0 {
        return Err(ApiError::bad_request(
            "interval_seconds must be greater than zero",
        ));
    }
    if req.last_run_unix.is_some_and(|ts| ts < 0) {
        return Err(ApiError::bad_request("last_run_unix must be non-negative"));
    }
    let last_status = check_opt(&req.last_status, "last_status", MAX_FIELD_LEN)?;

    let (status, Json(check)) = state.write_records(|r| {
        let id = explicit_id.unwrap_or_else(|| r.next_id("chk"));
        let check = HealthCheckSummary {
            id: id.clone(),
            name,
            check_type,
            target,
            interval_seconds: req.interval_seconds,
            enabled: req.enabled,
            last_status,
            last_run_unix: req.last_run_unix,
        };
        let known = r.synthetic_checks.iter().find(|item| item.id == id);
        if known.is_none_or(|known| known.target != check.target) {
            r.check_results.remove(&id);
        }
        upsert_item(&mut r.synthetic_checks, check, |item| item.id == id)
    })?;
    if let Some(pg) = &state.pg {
        super::pg_sync::persist_synthetic_check(pg, &check).await?;
    }
    let result = state.read_records(|r| r.check_results.get(&check.id).cloned());
    Ok((status, Json(record(check, result.as_ref()))))
}
