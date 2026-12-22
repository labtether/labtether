//! One day of device measurements, one point a minute, for the charts of a device.
//!
//! The points go to PostgreSQL in one insert a minute, and only for devices that measured
//! something since the last one. Without a database they stay in memory.

use std::collections::BTreeMap;
use std::sync::PoisonError;
use std::time::Duration;

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, Uri};
use labtether_client_core::device_details::MetricHistoryRecord;
use labtether_hub_core::HubEngine;
use labtether_hub_core::alerting::MetricSample;
use labtether_hub_core::device_details::DeviceMetrics;
use labtether_hub_core::telemetry::{MetricPoint, TelemetryWindow};
use labtether_hub_db::unix_now;
use labtether_protocol::canonical_enrollment_asset_id;
use serde_json::{Value, json};
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tokio::time::{self, MissedTickBehavior};

use crate::AppState;
use crate::http_util::{ApiError, require_bearer};

const WRITE_EVERY: Duration = Duration::from_secs(60);
/// The longest window, and an hour so that its first point is whole.
const KEEP_SECS: i64 = 25 * 3_600;
/// How many writes pass between two deletions of old points.
const PRUNE_EVERY: u32 = 30;

/// Writes the points until `shutdown` signals `true` or closes.
pub(crate) fn spawn(state: AppState, mut shutdown: watch::Receiver<bool>) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut ticker = time::interval(WRITE_EVERY);
        ticker.set_missed_tick_behavior(MissedTickBehavior::Skip);
        let mut written_until = unix_now();
        for tick in (0..PRUNE_EVERY).cycle() {
            tokio::select! {
                changed = shutdown.changed() => {
                    if changed.is_err() || *shutdown.borrow() {
                        return;
                    }
                }
                _ = ticker.tick() => {
                    let now = unix_now();
                    match write_once(&state, written_until).await {
                        Ok(()) => written_until = now,
                        Err(err) => eprintln!("labtether-hub: measurements were not saved: {err}"),
                    }
                    if tick == 0 {
                        prune(&state, now).await;
                    }
                }
            }
        }
    })
}

/// Saves the latest measurement of each device that sent one at `since` or later.
async fn write_once(state: &AppState, since: i64) -> Result<(), String> {
    let mut points = Vec::new();
    for (asset_id, metrics) in state.engine().details().metrics_since(since) {
        for (metric, value) in metrics.values() {
            points.push((asset_id.clone(), metric, value, metrics.updated_unix));
        }
    }
    if let Some(pg) = state.pg_repos() {
        let saved = pg.telemetry_ops.insert_metric_points(&points).await;
        return saved.map_err(|err| err.to_string());
    }
    let mut memory = state
        .telemetry()
        .write()
        .unwrap_or_else(PoisonError::into_inner);
    for (asset_id, metric, value, recorded_unix) in points {
        let point = MetricPoint {
            asset_id,
            metric: metric.to_owned(),
            value,
            recorded_unix,
        };
        memory.ingest(point).map_err(|err| err.to_string())?;
    }
    Ok(())
}

/// What the alert rules look at: every measurement made at `since` or later.
pub(crate) fn rule_samples(engine: Option<&HubEngine>, since: i64) -> Vec<MetricSample> {
    let measured = engine.map(|engine| engine.details().metrics_since(since));
    let mut samples = Vec::new();
    for (asset_id, metrics) in measured.into_iter().flatten() {
        samples.extend(metrics.values().map(|(metric, value)| MetricSample {
            asset_id: asset_id.clone(),
            metric: metric.to_owned(),
            value,
            timestamp_unix: metrics.updated_unix,
        }));
    }
    samples
}

/// The memory store has its own limit.
async fn prune(state: &AppState, now: i64) {
    let Some(pg) = state.pg_repos() else { return };
    let repo = &pg.telemetry_ops;
    let pruned = repo.prune_metric_points(&DeviceMetrics::NAMES, now - KEEP_SECS);
    if let Err(err) = pruned.await {
        eprintln!("labtether-hub: old measurements were not deleted: {err}");
    }
}

/// `?window=1h`, `6h` or `24h`.
fn asked_window(uri: &Uri) -> Result<TelemetryWindow, ApiError> {
    match uri.query().unwrap_or_default() {
        "" | "window=1h" => Ok(TelemetryWindow::OneHour),
        "window=6h" => Ok(TelemetryWindow::SixHours),
        "window=24h" => Ok(TelemetryWindow::TwentyFourHours),
        _ => Err(ApiError::bad_request("window must be 1h, 6h or 24h")),
    }
}

/// Few enough points for a chart, and none shorter than what is written.
fn step_secs(window: TelemetryWindow) -> i64 {
    match window {
        TelemetryWindow::OneHour => 60,
        TelemetryWindow::SixHours => 120,
        _ => 300,
    }
}

pub(crate) async fn device_metrics(
    State(state): State<AppState>,
    Path(asset_id): Path<String>,
    uri: Uri,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    require_bearer(state.api_tokens(), &headers)?;
    let window = asked_window(&uri)?;
    let asset_id = canonical_enrollment_asset_id(&asset_id);
    let assets = state.store().list_assets().await;
    let assets = assets.map_err(|err| ApiError::internal(err.to_string()))?;
    if !assets.iter().any(|asset| asset.asset_id == asset_id) {
        return Err(ApiError::not_found("The Hub does not know this device."));
    }
    let (now, step) = (unix_now(), step_secs(window));
    let from = now - window.duration_secs();
    let mut series: BTreeMap<String, Vec<(i64, f64)>> = BTreeMap::new();
    if let Some(pg) = state.pg_repos() {
        let repo = &pg.telemetry_ops;
        let rows = repo.average_metric_points(&asset_id, &DeviceMetrics::NAMES, from, step);
        let rows = rows
            .await
            .map_err(|err| ApiError::internal(err.to_string()))?;
        for row in rows {
            let points = series.entry(row.metric).or_default();
            points.push((row.at_unix, row.value));
        }
    } else {
        let memory = state
            .telemetry()
            .read()
            .unwrap_or_else(PoisonError::into_inner);
        for metric in DeviceMetrics::NAMES {
            let points = memory.query_points(&asset_id, metric, window, now);
            if !points.is_empty() {
                series.insert(metric.to_owned(), averages(&points, step));
            }
        }
    }
    let history = MetricHistoryRecord {
        window: window.as_str().to_owned(),
        from_unix: from,
        to_unix: now,
        step_secs: step,
        series,
    };
    Ok(Json(json!({ "data": history })))
}

/// The same averages the database makes. `points` go from oldest to newest.
fn averages(points: &[MetricPoint], step: i64) -> Vec<(i64, f64)> {
    let start = |point: &MetricPoint| point.recorded_unix / step * step;
    let steps = points.chunk_by(|a, b| start(a) == start(b));
    let average = |step: &[MetricPoint]| {
        let sum: f64 = step.iter().map(|point| point.value).sum();
        (start(&step[0]), sum / step.len() as f64)
    };
    steps.map(average).collect()
}

#[cfg(test)]
mod tests {
    use labtether_protocol::HeartbeatData;

    use super::*;

    /// Risk: a device that stopped sending gets a new point every minute, so its chart goes on.
    #[tokio::test]
    async fn only_new_measurements_become_points() {
        let state = AppState::default();
        let metadata = [("cpu_percent".to_owned(), "42.5".to_owned())];
        let heartbeat = HeartbeatData {
            metadata: metadata.into(),
            ..HeartbeatData::default()
        };
        state.engine().details().record("nas01", &heartbeat, 1_000);
        write_once(&state, 990).await.unwrap();
        write_once(&state, 1_050).await.unwrap();
        let kept = |metric| {
            let memory = state.telemetry().read().unwrap();
            memory.query_points("nas01", metric, TelemetryWindow::OneHour, 1_100)
        };
        assert_eq!(kept("cpu_percent").len(), 1);
        assert!(kept("memory_percent").is_empty());
    }
}
