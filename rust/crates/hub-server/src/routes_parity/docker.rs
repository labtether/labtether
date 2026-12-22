//! Docker v1 hosts, containers and stacks, read live from the configured Docker hosts.

use std::collections::BTreeMap;
use std::str::FromStr;

use axum::Json;
use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::HeaderMap;
use labtether_client_core::endpoints::ContainerSummary;
use labtether_connector_docker::ContainerAction;
use serde::{Deserialize, Serialize};

use crate::http_util::{ApiError, read_optional_json_body, require_bearer};

use super::{MAX_REQUEST_BYTES, ParityApiState};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DockerHostEntry {
    pub id: String,
    pub agent_id: String,
    pub hostname: String,
    pub status: String,
    pub container_count: usize,
}

#[derive(Debug, Clone, Serialize)]
pub(super) struct DockerHostsEnvelope {
    hosts: Vec<DockerHostEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DockerContainerEntry {
    pub id: String,
    pub host_id: String,
    pub name: String,
    pub image: String,
    pub state: String,
    pub status: String,
    pub ports: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub(super) struct DockerContainersEnvelope {
    containers: Vec<DockerContainerEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DockerStackRecord {
    pub id: String,
    pub host_id: String,
    pub name: String,
    pub status: String,
    pub service_count: usize,
}

#[derive(Debug, Clone, Serialize)]
pub(super) struct DockerStacksEnvelope {
    stacks: Vec<DockerStackRecord>,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct DockerActionBody {
    #[serde(default)]
    action: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub(super) struct DockerActionEnvelope {
    container_id: String,
    action: String,
    status: &'static str,
    result: DockerActionDetail,
}

#[derive(Debug, Clone, Serialize)]
struct DockerActionDetail {
    status: &'static str,
    message: String,
}

pub(super) async fn list_docker_hosts(
    State(state): State<ParityApiState>,
    headers: HeaderMap,
) -> Result<Json<DockerHostsEnvelope>, ApiError> {
    require_bearer(&state.api_tokens, &headers)?;
    let live = state.connectors.live_containers().await?;
    let mut hosts: BTreeMap<String, DockerHostEntry> = BTreeMap::new();
    for host in live.hosts {
        let status = if host.reachable { "online" } else { "offline" };
        hosts.insert(
            host.connector_id.clone(),
            DockerHostEntry {
                id: host.connector_id.clone(),
                agent_id: host.connector_id,
                hostname: host.name,
                status: status.to_owned(),
                container_count: host.container_count,
            },
        );
    }

    if let Ok(assets) = state.store.list_assets().await {
        for asset in assets {
            // `docker:docker01` is the device entry of the Docker host `docker01`.
            let known = asset
                .asset_id
                .strip_prefix("docker:")
                .is_some_and(|id| hosts.contains_key(id));
            let runs_docker = asset
                .capabilities
                .iter()
                .any(|cap| cap.eq_ignore_ascii_case("docker"));
            if runs_docker && !known {
                hosts
                    .entry(asset.asset_id.clone())
                    .or_insert_with(|| DockerHostEntry {
                        id: asset.asset_id.clone(),
                        agent_id: asset.asset_id,
                        hostname: asset.name,
                        status: asset.status,
                        container_count: 0,
                    });
            }
        }
    }

    for ctr in state.v2_compat.containers() {
        if let Some(host) = hosts.get_mut(&ctr.host_asset_id) {
            host.container_count += 1;
        }
    }
    Ok(Json(DockerHostsEnvelope {
        hosts: hosts.into_values().collect(),
    }))
}

pub(super) async fn list_docker_host_containers(
    State(state): State<ParityApiState>,
    Path(host_id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<DockerContainersEnvelope>, ApiError> {
    require_bearer(&state.api_tokens, &headers)?;
    let target = host_id.trim();
    let live = state.connectors.live_containers().await?;
    let error = live
        .hosts
        .iter()
        .find(|host| host.connector_id == target)
        .and_then(|host| host.error.clone());
    if let Some(error) = error {
        return Err(ApiError::bad_gateway(error));
    }
    let containers = live
        .containers
        .into_iter()
        .map(|item| item.record.summary)
        .chain(state.v2_compat.containers())
        .filter(|summary| summary.host_asset_id == target)
        .map(entry)
        .collect();
    Ok(Json(DockerContainersEnvelope { containers }))
}

fn entry(summary: ContainerSummary) -> DockerContainerEntry {
    DockerContainerEntry {
        id: summary.id,
        host_id: summary.host_asset_id,
        name: summary.name,
        image: summary.image,
        state: summary.state,
        status: summary.status,
        ports: summary.ports,
    }
}

pub(super) async fn docker_container_lifecycle(
    State(state): State<ParityApiState>,
    Path((container_id, raw_action)): Path<(String, String)>,
    headers: HeaderMap,
    body: Body,
) -> Result<Json<DockerActionEnvelope>, ApiError> {
    require_bearer(&state.api_tokens, &headers)?;
    let parsed_body: DockerActionBody = read_optional_json_body(body, MAX_REQUEST_BYTES).await?;
    let requested = if raw_action == "action" {
        parsed_body.action.unwrap_or_default()
    } else {
        raw_action
    };
    let requested = requested
        .trim()
        .trim_start_matches("container.")
        .to_ascii_lowercase();
    let action = ContainerAction::from_str(&requested)
        .map_err(|_| ApiError::bad_request("action must be start, stop, or restart"))?;

    let done = state
        .connectors
        .control_container(container_id.trim(), action)
        .await?;
    let past = match action {
        ContainerAction::Start => "Started",
        ContainerAction::Stop => "Stopped",
        ContainerAction::Restart => "Restarted",
    };
    Ok(Json(DockerActionEnvelope {
        container_id: done.container_id,
        action: requested,
        status: "succeeded",
        result: DockerActionDetail {
            status: "succeeded",
            message: format!("{past} {}.", done.name),
        },
    }))
}

pub(super) async fn list_docker_stacks(
    State(state): State<ParityApiState>,
    headers: HeaderMap,
) -> Result<Json<DockerStacksEnvelope>, ApiError> {
    require_bearer(&state.api_tokens, &headers)?;
    let stacks = compose_stacks(&state, None).await?;
    Ok(Json(DockerStacksEnvelope { stacks }))
}

pub(super) async fn list_docker_host_stacks(
    State(state): State<ParityApiState>,
    Path(host_id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<DockerStacksEnvelope>, ApiError> {
    require_bearer(&state.api_tokens, &headers)?;
    let stacks = compose_stacks(&state, Some(host_id.trim())).await?;
    Ok(Json(DockerStacksEnvelope { stacks }))
}

/// Groups containers by the Compose project that made them.
async fn compose_stacks(
    state: &ParityApiState,
    host_filter: Option<&str>,
) -> Result<Vec<DockerStackRecord>, ApiError> {
    let live = state.connectors.live_containers().await?;
    let mut counts: BTreeMap<(String, String), (usize, usize)> = BTreeMap::new();
    for item in live.containers {
        let summary = item.record.summary;
        let Some(project) = item.stack else { continue };
        if host_filter.is_some_and(|host| host != summary.host_asset_id) {
            continue;
        }
        let (all, running) = counts.entry((summary.host_asset_id, project)).or_default();
        *all += 1;
        *running += usize::from(summary.state.eq_ignore_ascii_case("running"));
    }
    let stacks = counts.into_iter().map(|((host_id, name), (all, running))| {
        let status = match running {
            0 => "stopped",
            _ if running == all => "running",
            _ => "partial",
        };
        DockerStackRecord {
            id: format!("{host_id}:{name}"),
            host_id,
            name,
            status: status.to_owned(),
            service_count: all,
        }
    });
    Ok(stacks.collect())
}
