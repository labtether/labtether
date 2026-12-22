//! Containers of the configured Docker hosts, together with containers other tools reported.

use axum::Json;
use axum::body::Body;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, Uri};
use labtether_client_core::endpoints::ContainerSummary;
use labtether_client_core::hub_records::{ContainerHostRecord, ContainerRecord};

use super::validation::{check_text, normalize_ports, parse_optional_id, query_param};
use super::{
    ApiError, MAX_FIELD_LEN, MAX_ID_LEN, MAX_NAME_LEN, MAX_URL_LEN, V2CompatState, read_json_body,
    require_bearer, upsert_item,
};

pub(super) async fn list_containers(
    State(state): State<V2CompatState>,
    headers: HeaderMap,
    uri: Uri,
) -> Result<Json<Vec<ContainerRecord>>, ApiError> {
    require_bearer(&state, &headers)?;
    let query = uri.query().unwrap_or_default();
    let host_id = query_param(query, "host_id")?;
    let running_only = match query_param(query, "running_only")?
        .map(|v| v.to_ascii_lowercase())
        .as_deref()
    {
        None | Some("false" | "0") => false,
        Some("true" | "1") => true,
        Some(_) => return Err(ApiError::bad_request("running_only must be true or false")),
    };
    let live = state.connectors.live_containers().await?;
    let mut records: Vec<ContainerRecord> = live.containers.into_iter().map(|c| c.record).collect();
    for summary in state.containers() {
        // A container that a Docker host lists itself is not shown twice.
        if !records.iter().any(|known| known.summary.id == summary.id) {
            records.push(ContainerRecord {
                summary,
                connector_id: None,
                can_control: false,
            });
        }
    }
    records.retain(|record| {
        let on_host = host_id
            .as_deref()
            .is_none_or(|id| record.summary.host_asset_id == id);
        on_host && (!running_only || record.summary.state.eq_ignore_ascii_case("running"))
    });
    Ok(Json(records))
}

pub(super) async fn list_container_hosts(
    State(state): State<V2CompatState>,
    headers: HeaderMap,
) -> Result<Json<Vec<ContainerHostRecord>>, ApiError> {
    require_bearer(&state, &headers)?;
    Ok(Json(state.connectors.live_containers().await?.hosts))
}

pub(super) async fn upsert_container(
    State(state): State<V2CompatState>,
    headers: HeaderMap,
    body: Body,
) -> Result<(StatusCode, Json<ContainerSummary>), ApiError> {
    require_bearer(&state, &headers)?;
    let req: ContainerSummary = read_json_body(body).await?;
    let explicit_id = parse_optional_id(&req.id)?;
    let host_asset_id = check_text(&req.host_asset_id, "host_asset_id", MAX_ID_LEN, true)?;
    let name = check_text(&req.name, "name", MAX_NAME_LEN, true)?;
    let image = check_text(&req.image, "image", MAX_URL_LEN, true)?;
    let ctr_state = check_text(&req.state, "state", MAX_FIELD_LEN, true)?;
    let status = check_text(&req.status, "status", MAX_NAME_LEN, false)?;
    let ports = normalize_ports(&req.ports)?;

    state.write_records(|r| {
        let id = explicit_id.unwrap_or_else(|| r.next_id("ctr"));
        let record = ContainerSummary {
            id: id.clone(),
            host_asset_id,
            name,
            image,
            state: ctr_state,
            status,
            ports,
        };
        upsert_item(&mut r.containers, record, |item| item.id == id)
    })
}
