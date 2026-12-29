//! What a container is and what it uses, and its removal.

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use labtether_client_core::containers::{
    ContainerDetailRecord, MountRecord, NetworkRecord, UsageRecord, VariableRecord,
};
use labtether_connector_docker::{ConnectorError, ContainerDetails, DockerClient, ImageReference};

use super::super::containers::{
    ACTION_TIMEOUT, COMPOSE_PROJECT_LABEL, is_unraid_host, unraid_container_name, unraid_ports,
};
use super::super::{ConnectorsApiState, require_bearer};
use super::{ApiError, refusal, runs_the_hub};
use crate::access;
use crate::http_util::finish_or_continue;

type Target = Path<(String, String)>;

impl ConnectorsApiState {
    /// The name of a container, for messages and the audit log.
    pub(in super::super) async fn container_name(
        &self,
        host_id: &str,
        container_id: &str,
    ) -> Result<String, ApiError> {
        if is_unraid_host(host_id) {
            let found = self
                .connections
                .as_ref()
                .and_then(|conns| conns.unraid_container(host_id, container_id));
            let Some((_, container)) = found else {
                return Err(missing(host_id));
            };
            return Ok(unraid_container_name(&container));
        }
        let (host, client) = self.docker_host(host_id)?;
        let all = client.list_containers(true).await;
        let all = all.map_err(|err| refusal(&host, "list its containers", &err))?;
        let found = all
            .into_iter()
            .find(|item| item.id.starts_with(container_id));
        let found = found.ok_or_else(|| missing(&host))?;
        let name = found.names.first().map(|name| name.trim_start_matches('/'));
        Ok(name.unwrap_or("a container").to_owned())
    }
}

fn missing(host: &str) -> ApiError {
    ApiError::not_found(format!("This container does not exist on {host}."))
}

pub(super) async fn inspect(
    client: &DockerClient,
    host: &str,
    container_id: &str,
) -> Result<ContainerDetails, ApiError> {
    client
        .container(container_id)
        .await
        .map_err(|err| match err {
            ConnectorError::HttpStatus { status: 404, .. } => missing(host),
            err => refusal(host, "read this container", &err),
        })
}

/// The image to pull for an update, or why there is none.
pub(super) fn newer_image(details: &ContainerDetails) -> Result<ImageReference, String> {
    let name = &details.name;
    if runs_the_hub(&details.id) {
        return Err(format!("The Hub runs in {name} and cannot replace itself."));
    }
    if details.auto_remove {
        return Err(format!(
            "Docker removes {name} when it stops, so there is no way back from an update."
        ));
    }
    let image = ImageReference::parse(&details.image)
        .filter(|image| !image.is_pinned() && !details.image.starts_with("sha256:"));
    image.ok_or_else(|| format!("{name} is set to one exact image, so there is no newer one."))
}

fn record(details: ContainerDetails) -> ContainerDetailRecord {
    let mounts = details.mounts.iter().map(|mount| {
        let is_volume = mount.kind == "volume";
        let source = if is_volume {
            &mount.name
        } else {
            &mount.source
        };
        MountRecord {
            source: source.clone(),
            target: mount.destination.clone(),
            read_only: !mount.writable,
            unnamed: is_volume && source.len() == 64,
        }
    });
    let networks = details.networks.iter().map(|network| NetworkRecord {
        name: network.name.clone(),
        address: network.address.clone(),
    });
    let environment = details.environment.iter().map(|item| item.name.clone());
    let is_known = |time: &String| !time.starts_with("0001-");
    ContainerDetailRecord {
        can_update: newer_image(&details).is_ok(),
        can_remove: !runs_the_hub(&details.id),
        mounts: mounts.collect(),
        networks: networks.collect(),
        environment: environment.collect(),
        stack: details.labels.get(COMPOSE_PROJECT_LABEL).cloned(),
        started_at: Some(details.state.started_at)
            .filter(is_known)
            .unwrap_or_default(),
        finished_at: Some(details.state.finished_at)
            .filter(is_known)
            .unwrap_or_default(),
        id: details.id,
        name: details.name,
        image: details.image,
        state: details.state.status,
        health: details.health,
        exit_code: details.state.exit_code,
        error: labtether_connector_docker::plain_reason(&details.state.error),
        restart_count: details.restart_count,
        restart_policy: details.restart_policy,
        privileged: details.privileged,
        ports: details.ports,
    }
}

pub(super) async fn read(
    State(state): State<ConnectorsApiState>,
    Path((id, container_id)): Target,
    headers: HeaderMap,
) -> Result<Json<ContainerDetailRecord>, ApiError> {
    require_bearer(&state, &headers)?;
    if is_unraid_host(&id) {
        let found = state
            .connections
            .as_ref()
            .and_then(|conns| conns.unraid_container(&id, &container_id));
        let Some((_, item)) = found else {
            return Err(missing(&id));
        };
        return Ok(Json(ContainerDetailRecord {
            name: unraid_container_name(&item),
            ports: unraid_ports(&item.ports),
            id: item.id,
            image: item.image,
            state: item.state.trim().to_ascii_lowercase(),
            ..ContainerDetailRecord::default()
        }));
    }
    let (host, client) = state.docker_host(&id)?;
    let details = inspect(&client, &host, &container_id).await?;
    Ok(Json(record(details)))
}

pub(super) async fn environment(
    State(state): State<ConnectorsApiState>,
    Path((id, container_id)): Target,
    headers: HeaderMap,
) -> Result<Json<Vec<VariableRecord>>, ApiError> {
    require_bearer(&state, &headers)?;
    if is_unraid_host(&id) {
        return Ok(Json(Vec::new()));
    }
    let (host, client) = state.docker_host(&id)?;
    let details = inspect(&client, &host, &container_id).await?;
    let target = format!("{} on {host}", details.name);
    state
        .audit
        .record("container.environment", &target, "applied", "")
        .await;
    let all = details.environment.into_iter().map(|item| VariableRecord {
        name: item.name,
        value: item.value,
    });
    Ok(Json(all.collect()))
}

pub(super) async fn usage(
    State(state): State<ConnectorsApiState>,
    Path((id, container_id)): Target,
    headers: HeaderMap,
) -> Result<Json<UsageRecord>, ApiError> {
    require_bearer(&state, &headers)?;
    if is_unraid_host(&id) {
        let exists = state
            .connections
            .as_ref()
            .and_then(|conns| conns.unraid_container(&id, &container_id))
            .is_some();
        if !exists {
            return Err(missing(&id));
        }
        return Ok(Json(UsageRecord::default()));
    }
    let (host, client) = state.docker_host(&id)?;
    let used = client.container_usage(&container_id).await;
    let used = used.map_err(|err| match err {
        ConnectorError::HttpStatus { status: 404, .. } => missing(&host),
        err => refusal(&host, "measure this container", &err),
    })?;
    Ok(Json(used.map_or_else(UsageRecord::default, |used| {
        UsageRecord {
            running: true,
            cpu_percent: used.cpu_percent,
            memory_bytes: used.memory_bytes,
            memory_limit_bytes: used.memory_limit_bytes,
        }
    })))
}

/// Networks that a new container can join.
pub(super) async fn networks(
    State(state): State<ConnectorsApiState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<Vec<String>>, ApiError> {
    require_bearer(&state, &headers)?;
    let (host, client) = state.docker_host(&id)?;
    let all = client.list_networks().await;
    let all = all.map_err(|err| refusal(&host, "list its networks", &err))?;
    let all = all.into_iter().filter(|network| network.driver != "null");
    let mut names: Vec<String> = all.map(|network| network.name).collect();
    names.sort();
    Ok(Json(names))
}

pub(super) async fn remove(
    State(state): State<ConnectorsApiState>,
    Path((id, container_id)): Target,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    require_bearer(&state, &headers)?;
    if is_unraid_host(&id) {
        return Err(ApiError::conflict("Remove Unraid containers in Unraid."));
    }
    let (host, client) = state.docker_host(&id)?;
    let details = inspect(&client, &host, &container_id).await?;
    let name = &details.name;
    if runs_the_hub(&details.id) {
        return Err(ApiError::conflict(format!("The Hub runs in {name}.")));
    }
    // The same guard as for an update, so a container is not removed while it is replaced.
    let change = state.changes.begin((&id, &host), name, "remove")?;
    change.step(format!("Removing {name}"));
    let label = name.clone();
    let actor = access::actor();
    let work = async move {
        let name = &details.name;
        let removed = client
            .with_timeout(ACTION_TIMEOUT)
            .remove_container(&details.id, true)
            .await
            .map_err(|err| refusal(&host, &format!("remove {name}"), &err));
        let (outcome, message) = match &removed {
            Ok(()) => ("applied", ""),
            Err(err) => ("failed", err.message()),
        };
        change.finish(removed.is_ok(), message);
        let target = format!("{name} on {host}");
        state
            .audit
            .record_for(&actor, "container.remove", &target, outcome, message)
            .await;
        removed
    };
    match finish_or_continue(work).await? {
        Some(removed) => removed.map(|()| StatusCode::NO_CONTENT),
        None => Err(ApiError::gateway_timeout(format!(
            "{label} is still being removed."
        ))),
    }
}
