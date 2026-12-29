//! Pure-Rust Prometheus exposition endpoint (`GET /metrics`, text format 0.0.4).
//!
//! Reads only fast local/in-memory Hub state (assets, live WebSocket connections, fresh device
//! readings, alerts, alert rules, connector poll statuses, storage volumes, and recent Docker
//! telemetry) so scrapes finish quickly without blocking on remote hosts.

mod infra;

use std::collections::{BTreeMap, HashSet};
use std::sync::PoisonError;

use axum::extract::State;
use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use labtether_hub_core::device_details::DeviceMetrics;
use labtether_hub_db::{NEVER_SEEN, StoredAlert, StoredAsset, unix_now};

use crate::daemons::alert_rules::FRESH_SECS;
use crate::http_util::{ApiError, extract_bearer};
use crate::{AppState, VERSION};
use infra::{PrometheusWriter, write_connector_metrics, write_storage_metrics};

const PROMETHEUS_CONTENT_TYPE: &str = "text/plain; version=0.0.4; charset=utf-8";

/// Serves Prometheus text exposition metrics for callers with `hub:read`.
pub(crate) async fn prometheus_metrics(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let token = extract_bearer(&headers).ok_or_else(ApiError::unauthorized)?;
    state
        .api_tokens()
        .verify(token)
        .map_err(|_| ApiError::unauthorized())?;

    let now = unix_now();
    let mut assets = state
        .store()
        .list_assets()
        .await
        .map_err(|_| ApiError::internal("The Hub could not read its devices."))?;
    assets.sort_by(|a, b| a.asset_id.cmp(&b.asset_id));

    let mut alerts = state
        .store()
        .list_alerts()
        .await
        .map_err(|_| ApiError::internal("The Hub could not read its alerts."))?;
    alerts.extend(state.v2_compat().health_check_alerts());

    let connected = state.devices().connected();
    let rules_count = state
        .alerting()
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .list_rules()
        .len();

    let mut out = PrometheusWriter::with_capacity(4096);
    write_hub_metrics(&mut out, state.started_unix(), now);
    write_asset_metrics(&mut out, &state, &assets, &connected, now);
    write_alert_metrics(&mut out, &assets, &alerts, rules_count);
    write_connector_metrics(&mut out, &state, now);
    write_storage_metrics(&mut out, &state);

    Ok((
        StatusCode::OK,
        [
            (CONTENT_TYPE, PROMETHEUS_CONTENT_TYPE),
            (CACHE_CONTROL, "no-store"),
        ],
        out.into_string(),
    )
        .into_response())
}

fn write_hub_metrics(out: &mut PrometheusWriter, started_unix: i64, now: i64) {
    out.header(
        "labtether_hub_info",
        "gauge",
        "LabTether Hub version metadata.",
    );
    out.sample("labtether_hub_info", &[("version", VERSION)], 1.0);

    out.header(
        "labtether_hub_uptime_seconds",
        "gauge",
        "Seconds since the LabTether Hub process started.",
    );
    let uptime = now.saturating_sub(started_unix).max(0) as f64;
    out.sample("labtether_hub_uptime_seconds", &[], uptime);
}

fn write_asset_metrics(
    out: &mut PrometheusWriter,
    state: &AppState,
    assets: &[StoredAsset],
    connected: &HashSet<String>,
    now: i64,
) {
    let mut by_status: BTreeMap<&str, usize> = BTreeMap::from([
        ("online", 0),
        ("offline", 0),
        ("degraded", 0),
        ("unknown", 0),
    ]);
    for asset in assets {
        let bucket = match asset.status.trim().to_ascii_lowercase().as_str() {
            "online" => "online",
            "offline" => "offline",
            "degraded" => "degraded",
            _ => "unknown",
        };
        *by_status.entry(bucket).or_insert(0) += 1;
    }
    out.header(
        "labtether_assets_total",
        "gauge",
        "Number of tracked assets grouped by status.",
    );
    for (status, count) in by_status {
        out.sample(
            "labtether_assets_total",
            &[("status", status)],
            count as f64,
        );
    }

    if assets.is_empty() {
        return;
    }

    out.header(
        "labtether_agent_connected",
        "gauge",
        "Whether an asset is currently connected or online (1) or not (0).",
    );
    for asset in assets {
        let is_up = connected.contains(&asset.asset_id)
            || asset.status.trim().eq_ignore_ascii_case("online");
        out.sample(
            "labtether_agent_connected",
            &[
                ("asset_id", &asset.asset_id),
                ("asset_name", &asset.name),
                ("platform", &asset.platform),
            ],
            if is_up { 1.0 } else { 0.0 },
        );
    }

    let seen: Vec<&StoredAsset> = assets
        .iter()
        .filter(|asset| asset.last_seen_unix > NEVER_SEEN)
        .collect();
    if !seen.is_empty() {
        out.header(
            "labtether_agent_last_heartbeat_age_seconds",
            "gauge",
            "Seconds elapsed since the last seen heartbeat or poll for each asset.",
        );
        for asset in seen {
            let age = now.saturating_sub(asset.last_seen_unix).max(0) as f64;
            out.sample(
                "labtether_agent_last_heartbeat_age_seconds",
                &[("asset_id", &asset.asset_id), ("asset_name", &asset.name)],
                age,
            );
        }
    }

    let fresh: Vec<(&StoredAsset, DeviceMetrics)> = assets
        .iter()
        .filter_map(|asset| {
            let metrics = state.engine().details().get(&asset.asset_id).metrics?;
            (now.saturating_sub(metrics.updated_unix) <= FRESH_SECS).then_some((asset, metrics))
        })
        .collect();
    if fresh.is_empty() {
        return;
    }

    write_device_gauge(
        out,
        &fresh,
        "labtether_asset_cpu_percent",
        "Most recent CPU utilization percentage reported by the asset.",
        |m| m.cpu_percent,
    );
    write_device_gauge(
        out,
        &fresh,
        "labtether_asset_memory_percent",
        "Most recent memory utilization percentage reported by the asset.",
        |m| m.memory_percent,
    );
    write_device_gauge(
        out,
        &fresh,
        "labtether_asset_disk_percent",
        "Most recent root disk utilization percentage reported by the asset.",
        |m| m.disk_percent,
    );
    write_device_gauge(
        out,
        &fresh,
        "labtether_asset_network_rx_bytes_per_second",
        "Most recent network receive throughput in bytes per second.",
        |m| m.network_rx_bytes_per_sec,
    );
    write_device_gauge(
        out,
        &fresh,
        "labtether_asset_network_tx_bytes_per_second",
        "Most recent network transmit throughput in bytes per second.",
        |m| m.network_tx_bytes_per_sec,
    );
    write_device_gauge(
        out,
        &fresh,
        "labtether_asset_temperature_celsius",
        "Most recent temperature reading in Celsius reported by the asset.",
        |m| m.temperature_celsius,
    );
}

fn write_device_gauge(
    out: &mut PrometheusWriter,
    fresh: &[(&StoredAsset, DeviceMetrics)],
    name: &str,
    help: &str,
    pick: impl Fn(&DeviceMetrics) -> Option<f64>,
) {
    let mut emitted_header = false;
    for (asset, metrics) in fresh {
        let Some(value) = pick(metrics).filter(|v| v.is_finite()) else {
            continue;
        };
        if !emitted_header {
            out.header(name, "gauge", help);
            emitted_header = true;
        }
        out.sample(
            name,
            &[("asset_id", &asset.asset_id), ("asset_name", &asset.name)],
            value,
        );
    }
}

fn write_alert_metrics(
    out: &mut PrometheusWriter,
    assets: &[StoredAsset],
    alerts: &[StoredAlert],
    rules_count: usize,
) {
    let firing = alerts.iter().filter(|a| a.active).count();
    let acked = alerts.iter().filter(|a| a.active && a.acknowledged).count();

    out.header(
        "labtether_alerts_firing",
        "gauge",
        "Number of currently active alerts.",
    );
    out.sample("labtether_alerts_firing", &[], firing as f64);

    out.header(
        "labtether_alerts_acknowledged",
        "gauge",
        "Number of active alerts that have been acknowledged.",
    );
    out.sample("labtether_alerts_acknowledged", &[], acked as f64);

    out.header(
        "labtether_alerts_rules",
        "gauge",
        "Number of configured threshold alert rules.",
    );
    out.sample("labtether_alerts_rules", &[], rules_count as f64);

    let online = assets
        .iter()
        .filter(|a| a.status.trim().eq_ignore_ascii_case("online"))
        .count();
    let reliability = if assets.is_empty() {
        100.0
    } else {
        (online as f64 / assets.len() as f64) * 100.0
    };
    out.header(
        "labtether_site_reliability_score",
        "gauge",
        "Percentage of tracked assets currently online (0-100).",
    );
    out.sample(
        "labtether_site_reliability_score",
        &[("site_name", "default")],
        reliability,
    );
}
