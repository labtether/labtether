//! Route handlers for authenticated connector API endpoints.

use std::str::FromStr;

use axum::Json;
use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, Uri};
use labtether_connector_docker::{ContainerAction, DockerContainer, validate_container_id};
use labtether_connector_integrations::{HaEntityState, ProbeResult};
use labtether_connector_proxmox::{GuestKind, ProxmoxNode};
use labtether_connector_storage::{PbsDatastore, TrueNasPool, validate_unraid_id};

use super::containers::is_unraid_host;

use super::errors::{
    ApiError, map_docker_error, map_ha_error, map_probe_error, map_proxmox_error, map_storage_error,
};
use super::models::{
    ConnectorSummary, DockerActionResponse, ProbeRequest, ProxmoxGuestSummary, parse_all_query,
};
use super::{ConnectorsApiState, MAX_REQUEST_BYTES, read_json_body, require_bearer};

pub(super) async fn list_connectors(
    State(state): State<ConnectorsApiState>,
    headers: HeaderMap,
) -> Result<Json<Vec<ConnectorSummary>>, ApiError> {
    require_bearer(&state, &headers)?;
    Ok(Json(state.list_configured_connectors()))
}

pub(super) async fn proxmox_nodes(
    State(state): State<ConnectorsApiState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<Vec<ProxmoxNode>>, ApiError> {
    require_bearer(&state, &headers)?;
    if let Some(demo) = state.demo_data()
        && let Some(nodes) = demo.proxmox_nodes.get(&id)
    {
        return Ok(Json(nodes.clone()));
    }
    let client = state.read_registry(|reg| {
        reg.proxmox
            .get(&id)
            .map(|entry| entry.client.clone())
            .ok_or_else(|| ApiError::not_found("proxmox connector not found"))
    })??;
    let nodes = client.list_nodes().await.map_err(map_proxmox_error)?;
    Ok(Json(nodes))
}

pub(super) async fn proxmox_node_guests(
    State(state): State<ConnectorsApiState>,
    Path((id, node)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<Json<Vec<ProxmoxGuestSummary>>, ApiError> {
    require_bearer(&state, &headers)?;
    if let Some(demo) = state.demo_data()
        && let Some(guests) = demo.proxmox_guests.get(&(id.clone(), node.clone()))
    {
        return Ok(Json(guests.clone()));
    }
    let client = state.read_registry(|reg| {
        reg.proxmox
            .get(&id)
            .map(|entry| entry.client.clone())
            .ok_or_else(|| ApiError::not_found("proxmox connector not found"))
    })??;
    let qemu = client
        .list_qemu_vms(&node)
        .await
        .map_err(map_proxmox_error)?;
    let lxc = client
        .list_lxc_containers(&node)
        .await
        .map_err(map_proxmox_error)?;
    let mut guests = Vec::with_capacity(qemu.len() + lxc.len());
    for guest in qemu {
        guests.push(ProxmoxGuestSummary {
            kind: GuestKind::Qemu,
            guest,
        });
    }
    for guest in lxc {
        guests.push(ProxmoxGuestSummary {
            kind: GuestKind::Lxc,
            guest,
        });
    }
    Ok(Json(guests))
}

pub(super) async fn docker_containers(
    State(state): State<ConnectorsApiState>,
    Path(id): Path<String>,
    headers: HeaderMap,
    uri: Uri,
) -> Result<Json<Vec<DockerContainer>>, ApiError> {
    require_bearer(&state, &headers)?;
    let all = parse_all_query(uri.query())?;
    if let Some(demo) = state.demo_data()
        && let Some(ctrs) = demo.docker_containers.get(&id)
    {
        let filtered = if all {
            ctrs.clone()
        } else {
            ctrs.iter()
                .filter(|c| c.state.eq_ignore_ascii_case("running"))
                .cloned()
                .collect()
        };
        return Ok(Json(filtered));
    }
    let client = state.read_registry(|reg| {
        reg.docker
            .get(&id)
            .map(|entry| entry.client.clone())
            .ok_or_else(|| ApiError::not_found("docker connector not found"))
    })??;
    let containers = client
        .list_containers(all)
        .await
        .map_err(map_docker_error)?;
    Ok(Json(containers))
}

pub(super) async fn docker_container_action(
    State(state): State<ConnectorsApiState>,
    Path((id, container_id, action)): Path<(String, String, String)>,
    headers: HeaderMap,
) -> Result<Json<DockerActionResponse>, ApiError> {
    require_bearer(&state, &headers)?;
    if is_unraid_host(&id) {
        validate_unraid_id(&container_id).map_err(|err| ApiError::bad_request(err.to_string()))?;
    } else {
        validate_container_id(&container_id).map_err(map_docker_error)?;
    }
    let parsed_action = if action.trim() != action {
        return Err(ApiError::bad_request("expected start, stop, or restart"));
    } else {
        ContainerAction::from_str(&action).map_err(map_docker_error)?
    };
    let label = state.container_name(&id, &container_id).await?;
    state
        .control_on_host(&id, &container_id, &label, parsed_action)
        .await?;
    Ok(Json(DockerActionResponse {
        connector_id: id,
        container_id,
        action: parsed_action,
        status: "applied".to_owned(),
    }))
}

pub(super) async fn truenas_pools(
    State(state): State<ConnectorsApiState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<Vec<TrueNasPool>>, ApiError> {
    require_bearer(&state, &headers)?;
    if let Some(demo) = state.demo_data()
        && let Some(pools) = demo.truenas_pools.get(&id)
    {
        return Ok(Json(pools.clone()));
    }
    let client = state.read_registry(|reg| {
        reg.truenas
            .get(&id)
            .map(|entry| entry.client.clone())
            .ok_or_else(|| ApiError::not_found("truenas connector not found"))
    })??;
    let pools = client
        .list_pools()
        .await
        .map_err(|err| map_storage_error("truenas", err))?;
    Ok(Json(pools))
}

pub(super) async fn pbs_datastores(
    State(state): State<ConnectorsApiState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<Vec<PbsDatastore>>, ApiError> {
    require_bearer(&state, &headers)?;
    if let Some(demo) = state.demo_data()
        && let Some(stores) = demo.pbs_datastores.get(&id)
    {
        return Ok(Json(stores.clone()));
    }
    let client = state.read_registry(|reg| {
        reg.pbs
            .get(&id)
            .map(|entry| entry.client.clone())
            .ok_or_else(|| ApiError::not_found("pbs connector not found"))
    })??;
    let datastores = client
        .list_datastores()
        .await
        .map_err(|err| map_storage_error("pbs", err))?;
    Ok(Json(datastores))
}

pub(super) async fn homeassistant_states(
    State(state): State<ConnectorsApiState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<Vec<HaEntityState>>, ApiError> {
    require_bearer(&state, &headers)?;
    let client = state.read_registry(|reg| {
        reg.home_assistant
            .get(&id)
            .map(|entry| entry.client.clone())
            .ok_or_else(|| ApiError::not_found("home assistant connector not found"))
    })??;
    let states = client.list_states().await.map_err(map_ha_error)?;
    Ok(Json(states))
}

pub(super) async fn probe_service(
    State(state): State<ConnectorsApiState>,
    headers: HeaderMap,
    body: Body,
) -> Result<Json<ProbeResult>, ApiError> {
    require_bearer(&state, &headers)?;
    let req: ProbeRequest = read_json_body(body, MAX_REQUEST_BYTES).await?;
    let probe = state.read_registry(|reg| {
        reg.probe
            .clone()
            .ok_or_else(|| ApiError::unavailable("web service probe unavailable"))
    })??;
    let result = probe.probe(&req.url).await.map_err(map_probe_error)?;
    Ok(Json(result))
}
