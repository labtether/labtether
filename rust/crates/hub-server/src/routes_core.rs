//! Hub identity, devices, their alerts and the HTTP heartbeat.

use std::sync::PoisonError;

use axum::Json;
use axum::extract::{Path, State};
use axum::http::HeaderMap;
use labtether_client_core::hub_records::{AlertRecord, NodeMetrics, NodeRecord, RuleBreach};
use labtether_client_core::{AlertAckResponse, AlertSummary, HeartbeatAck, NodeSummary};
use labtether_hub_core::HubError;
use labtether_hub_core::alerting::Breach;
use labtether_hub_core::device_alerts::AlertKind;
use labtether_hub_db::unix_now;
use labtether_protocol::HeartbeatData;
use serde::Serialize;

use crate::daemons::alert_rules::FRESH_SECS;
use crate::http_util::{ApiError, extract_bearer};
use crate::routes_v2_compat::HEALTH_CHECK_ALERT_PREFIX;
use crate::sign_in_limit::Client;
use crate::ws_broker::HubEvent;
use crate::{AppState, VERSION};

/// Answer of `GET /`, for a person or app that asks what runs here.
#[derive(Debug, Serialize)]
pub(crate) struct Identity {
    service: &'static str,
    name: &'static str,
    version: &'static str,
}

/// Answer of `GET /healthz`.
#[derive(Debug, Serialize)]
pub(crate) struct Health {
    status: &'static str,
    service: &'static str,
    version: &'static str,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    demo_mode: bool,
}

pub(crate) async fn identity() -> Json<Identity> {
    Json(Identity {
        service: "labtether-hub",
        name: "LabTether Hub",
        version: VERSION,
    })
}

pub(crate) async fn healthz(State(state): State<AppState>) -> Json<Health> {
    Json(Health {
        status: "ok",
        service: "labtether",
        version: VERSION,
        demo_mode: state.is_demo_mode(),
    })
}

pub(crate) async fn list_nodes(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Vec<NodeRecord>>, ApiError> {
    let token = extract_bearer(&headers).ok_or_else(ApiError::unauthorized)?;
    let assets = state.engine().list_assets(token).await;
    let assets = assets.map_err(map_hub_error)?;
    let connected = state.devices().connected();
    let now = unix_now();
    let alerting = state.alerting().read();
    let alerting = alerting.unwrap_or_else(PoisonError::into_inner);
    let nodes = assets.into_iter().map(|asset| {
        let details = state.engine().details().get(&asset.asset_id);
        NodeRecord {
            connected: connected.contains(&asset.asset_id),
            device_type: asset.device_type,
            source: asset.source,
            agent_version: details.agent_version,
            breaches: details.metrics.as_ref().map_or_else(Vec::new, |metrics| {
                let fresh = now - metrics.updated_unix <= FRESH_SECS;
                let alerting = fresh.then(|| alerting.breaches(&asset.asset_id, now));
                alerting.into_iter().flatten().map(rule_breach).collect()
            }),
            metrics: details.metrics.map(|metrics| NodeMetrics {
                cpu_percent: metrics.cpu_percent,
                memory_percent: metrics.memory_percent,
                disk_percent: metrics.disk_percent,
                network_rx_bytes_per_sec: metrics.network_rx_bytes_per_sec,
                network_tx_bytes_per_sec: metrics.network_tx_bytes_per_sec,
                temperature_celsius: metrics.temperature_celsius,
                updated_unix: metrics.updated_unix,
            }),
            summary: NodeSummary {
                asset_id: asset.asset_id,
                name: asset.name,
                status: asset.status,
                platform: asset.platform,
                capabilities: asset.capabilities,
                last_seen_unix: asset.last_seen_unix,
            },
        }
    });
    Ok(Json(nodes.collect()))
}

fn rule_breach(breach: Breach) -> RuleBreach {
    RuleBreach {
        rule: breach.rule,
        metric: breach.metric,
        comparator: breach.comparator.as_str().to_owned(),
        threshold: breach.threshold,
        severity: breach.severity.as_str().to_owned(),
        since_unix: breach.since_unix,
    }
}

pub(crate) async fn list_alerts(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Vec<AlertRecord>>, ApiError> {
    let token = extract_bearer(&headers).ok_or_else(ApiError::unauthorized)?;
    let mut alerts = state
        .engine()
        .list_alerts(token)
        .await
        .map_err(map_hub_error)?;
    alerts.extend(state.v2_compat().health_check_alerts());
    let now = unix_now();
    let records = alerts.into_iter().map(|alert| {
        let kind = AlertKind::of_summary(&alert.summary);
        let suppression = state.engine().suppression();
        let severity = suppression.severity(&alert.asset_id, &alert.summary);
        AlertRecord {
            kind: kind.as_str().to_owned(),
            severity: severity.as_str().to_owned(),
            started_unix: alert.started_unix,
            acknowledged_unix: alert.acknowledged_unix,
            resolved_unix: alert.resolved_unix,
            silenced: suppression.is_silenced(&alert.asset_id, now),
            summary: AlertSummary {
                asset_id: alert.asset_id,
                asset_name: alert.asset_name,
                summary: alert.summary,
                active: alert.active,
                acknowledged: alert.acknowledged,
                updated_unix: alert.updated_unix,
            },
        }
    });
    Ok(Json(records.collect()))
}

pub(crate) async fn ack_alert(
    State(state): State<AppState>,
    Path(asset_id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<AlertAckResponse>, ApiError> {
    let token = extract_bearer(&headers).ok_or_else(ApiError::unauthorized)?;
    let acked = if asset_id.starts_with(HEALTH_CHECK_ALERT_PREFIX) {
        state
            .api_tokens()
            .verify(token)
            .map_err(|_| ApiError::unauthorized())?;
        state
            .v2_compat()
            .acknowledge_health_check_alert(&asset_id)
            .ok_or_else(|| ApiError::not_found(format!("There is no open alert for {asset_id}.")))?
    } else {
        state
            .engine()
            .acknowledge_alert(token, &asset_id)
            .await
            .map_err(map_hub_error)?
    };
    let audit = state.audit();
    audit
        .record("alert.acknowledged", &acked.asset_id, "applied", "")
        .await;
    state.events().publish(HubEvent::AlertChanged {
        asset_id: acked.asset_id.clone(),
        active: acked.active,
        acknowledged: acked.acknowledged,
        summary: acked.summary.clone(),
    });
    Ok(Json(AlertAckResponse {
        asset_id: acked.asset_id,
        acknowledged: acked.acknowledged,
    }))
}

pub(crate) async fn post_heartbeat(
    State(state): State<AppState>,
    client: Client,
    headers: HeaderMap,
    Json(heartbeat): Json<HeartbeatData>,
) -> Result<Json<HeartbeatAck>, ApiError> {
    let token = extract_bearer(&headers).ok_or_else(ApiError::unauthorized)?;
    let access = state.access();
    access.check(token, client).await?;
    access
        .admit_known(token, &heartbeat.asset_id, &heartbeat.name)
        .await?;
    let outcome = {
        let _not_removed_meanwhile = state.engine().recording().await;
        if !access.still_admits(token, &heartbeat.asset_id) {
            return Err(ApiError::unauthorized());
        }
        state.engine().accept_heartbeat(&heartbeat).await
    };
    let outcome = outcome.map_err(map_hub_error)?;
    if let Some(alert) = outcome.alert {
        state.events().publish(HubEvent::AlertChanged {
            asset_id: alert.asset_id,
            active: alert.active,
            acknowledged: alert.acknowledged,
            summary: alert.summary,
        });
    }
    Ok(Json(HeartbeatAck {
        asset_id: outcome.asset_id,
        accepted: true,
        status: outcome.status,
    }))
}

fn map_hub_error(err: HubError) -> ApiError {
    match err {
        HubError::Unauthorized => ApiError::unauthorized(),
        HubError::InvalidAsset => ApiError::bad_request("This device ID is not valid."),
        HubError::NotFound(id) => ApiError::not_found(format!("There is no open alert for {id}.")),
        HubError::Storage(_) => ApiError::internal("The Hub could not read its database."),
    }
}
