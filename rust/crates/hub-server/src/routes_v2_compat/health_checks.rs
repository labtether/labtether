//! Health checks and what their last run found.

use labtether_client_core::endpoints::HealthCheckSummary;
use labtether_client_core::hub_records::HealthCheckRecord;

use super::V2CompatState;
use crate::edits::Editable;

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

    /// Stores the newest result of a check, unless the check has another target by now.
    pub async fn save_check_result(
        &self,
        check: &HealthCheckSummary,
        result: CheckResult,
    ) -> Result<(), String> {
        let id = check.id.as_str();
        let known = self.write_records(|records| {
            let mut checks = records.synthetic_checks.iter();
            let known = checks.any(|known| known.id == id && known.target == check.target);
            if known {
                records.check_results.insert(id.to_owned(), result.clone());
            }
            known
        });
        if known {
            self.evaluate_check_alert(check, &result);
        }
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

pub(super) fn record(
    mut summary: HealthCheckSummary,
    result: Option<&CheckResult>,
) -> HealthCheckRecord {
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
        version: summary.version(),
        state: state.to_owned(),
        last_latency_ms: result.and_then(|result| result.latency_ms),
        last_error: result.and_then(|result| result.error.clone()),
        summary,
    }
}
