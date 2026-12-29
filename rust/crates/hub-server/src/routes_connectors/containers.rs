//! Containers of every configured Docker host: listed live, and started, stopped or
//! restarted through the host that runs them.

use std::time::Duration;

use labtether_client_core::connections::ConnectionKind;
use labtether_client_core::endpoints::ContainerSummary;
use labtether_client_core::hub_records::{ContainerHostRecord, ContainerRecord};
use labtether_connector_docker::{
    ConnectorError, ContainerAction, ContainerPort, DockerClient, DockerContainer, plain_reason,
};
use labtether_connector_storage::{UnraidContainer, UnraidContainerPort};
use tokio::task::JoinSet;

use super::ConnectorsApiState;
use super::errors::ApiError;

/// Docker gives a container 10 seconds to stop before it answers.
pub(super) const ACTION_TIMEOUT: Duration = Duration::from_secs(60);
pub(super) const COMPOSE_PROJECT_LABEL: &str = "com.docker.compose.project";

/// A container found on a Docker host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LiveContainer {
    pub record: ContainerRecord,
    /// Name of the Compose project it belongs to.
    pub stack: Option<String>,
}

/// What the Docker hosts answered, ordered by connector and container name.
#[derive(Debug, Clone, Default)]
pub(crate) struct LiveContainers {
    pub hosts: Vec<ContainerHostRecord>,
    pub containers: Vec<LiveContainer>,
}

impl LiveContainers {
    /// Finds one container by id, short id or name.
    fn find(&self, wanted: &str) -> Option<&LiveContainer> {
        let named = self.containers.iter().find(|item| {
            let summary = &item.record.summary;
            summary.id == wanted || summary.name == wanted
        });
        named.or_else(|| {
            let mut matches = self
                .containers
                .iter()
                .filter(|item| wanted.len() >= 12 && item.record.summary.id.starts_with(wanted));
            matches.next().filter(|_| matches.next().is_none())
        })
    }
}

/// A container action that the Docker host carried out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ContainerActionDone {
    pub container_id: String,
    pub name: String,
}

impl ConnectorsApiState {
    pub(super) fn docker_hosts(&self) -> Result<Vec<(String, String, DockerClient)>, ApiError> {
        let mut hosts: Vec<_> = self.read_registry(|reg| {
            reg.docker
                .iter()
                .map(|(id, entry)| (id.clone(), entry.name.clone(), entry.client.clone()))
                .collect()
        })?;
        if let Some(connections) = &self.connections {
            hosts.extend(connections.docker_environments());
        }
        Ok(hosts)
    }

    /// Finds one host by the ID of its connector.
    pub(super) fn docker_host(&self, id: &str) -> Result<(String, DockerClient), ApiError> {
        let mut hosts = self.docker_hosts()?.into_iter();
        let host = hosts.find(|(known, ..)| known == id);
        let host = host.map(|(_, name, client)| (name, client));
        host.ok_or_else(|| ApiError::not_found("This Docker host does not exist."))
    }

    /// Asks every Docker host for its containers at the same time.
    pub(crate) async fn live_containers(&self) -> Result<LiveContainers, ApiError> {
        if let Some(demo) = self.demo_data() {
            return Ok(demo.live_containers.clone());
        }
        if self.has_pending_swaps() {
            self.try_recover_pending_swaps();
        }
        let mut asked = JoinSet::new();
        for (id, name, client) in self.docker_hosts()? {
            asked.spawn(async move { (client.list_containers(true).await, id, name) });
        }
        let mut found = LiveContainers::default();
        while let Some(answer) = asked.join_next().await {
            let Ok((result, id, name)) = answer else {
                continue;
            };
            let (count, error) = match result {
                Ok(containers) => {
                    let count = containers.len();
                    let records = containers.into_iter().map(|item| live(&id, item));
                    found.containers.extend(records);
                    (count, None)
                }
                Err(err) => (0, Some(list_error(&name, &err))),
            };
            found.hosts.push(ContainerHostRecord {
                connector_id: id,
                name,
                reachable: error.is_none(),
                container_count: count,
                error,
            });
        }
        if let Some(connections) = &self.connections {
            for host in connections.unraid_container_hosts() {
                let count = host.containers.len();
                let connector_id = host.host_asset_id;
                let records = host
                    .containers
                    .into_iter()
                    .map(|item| live_unraid(&connector_id, item));
                found.containers.extend(records);
                found.hosts.push(ContainerHostRecord {
                    connector_id,
                    name: host.name,
                    reachable: true,
                    container_count: count,
                    error: None,
                });
            }
        }
        for (connector_id, name, problem) in self.unusable_docker_hosts() {
            found.hosts.push(ContainerHostRecord {
                connector_id,
                name,
                error: Some(problem),
                ..ContainerHostRecord::default()
            });
        }
        found
            .hosts
            .sort_by(|a, b| a.connector_id.cmp(&b.connector_id));
        found.containers.sort_by(|a, b| {
            let key = |item: &LiveContainer| {
                let summary = &item.record.summary;
                (summary.host_asset_id.clone(), summary.name.clone())
            };
            key(a).cmp(&key(b))
        });
        Ok(found)
    }

    /// Starts, stops or restarts a container wherever it runs.
    pub(crate) async fn control_container(
        &self,
        wanted: &str,
        action: ContainerAction,
    ) -> Result<ContainerActionDone, ApiError> {
        let live = self.live_containers().await?;
        let Some(found) = live.find(wanted) else {
            if let Some(silent) = live.hosts.iter().find(|host| !host.reachable) {
                let error = silent.error.clone().unwrap_or_default();
                return Err(ApiError::bad_gateway(error));
            }
            return Err(if live.hosts.is_empty() {
                ApiError::conflict("No Docker host is connected.")
            } else {
                ApiError::not_found(format!("No Docker host has a container named {wanted}."))
            });
        };
        let summary = &found.record.summary;
        self.control_on_host(&summary.host_asset_id, &summary.id, &summary.name, action)
            .await?;
        Ok(ContainerActionDone {
            container_id: summary.id.clone(),
            name: summary.name.clone(),
        })
    }

    /// Sends an action to one Docker host. `label` is how errors name the container.
    pub(crate) async fn control_on_host(
        &self,
        connector_id: &str,
        container_id: &str,
        label: &str,
        action: ContainerAction,
    ) -> Result<(), ApiError> {
        if is_unraid_host(connector_id) {
            let Some(connections) = &self.connections else {
                return Err(ApiError::not_found("This Unraid host does not exist."));
            };
            let fallback_host = connections
                .unraid_container(connector_id, container_id)
                .map(|(host, _)| host)
                .unwrap_or_else(|| connector_id.to_owned());
            let result = connections
                .control_unraid_container(connector_id, container_id, action)
                .await;
            let (host, outcome, detail) = match &result {
                Ok(host) => (host.as_str(), "applied", ""),
                Err(err) => (fallback_host.as_str(), "failed", err.message()),
            };
            let target = format!("{label} on {host}");
            let kind = format!("container.{}", action.as_str());
            self.audit.record(&kind, &target, outcome, detail).await;
            return result.map(|_| ());
        }
        let (host, client) = self.docker_host(connector_id)?;
        let result = client
            .with_timeout(ACTION_TIMEOUT)
            .container_action(container_id, action)
            .await
            .map_err(|err| action_error(&host, label, action, &err));
        let outcome = if result.is_ok() { "applied" } else { "failed" };
        let detail = result.as_ref().err().map_or("", |err| err.message());
        let target = format!("{label} on {host}");
        let kind = format!("container.{}", action.as_str());
        self.audit.record(&kind, &target, outcome, detail).await;
        result
    }
}

pub(super) fn is_unraid_host(connector_id: &str) -> bool {
    connector_id
        .strip_prefix(ConnectionKind::Unraid.slug())
        .is_some_and(|rest| rest.starts_with(':'))
}

pub(super) fn unraid_container_name(item: &UnraidContainer) -> String {
    item.names
        .first()
        .map(|name| name.trim_start_matches('/').to_owned())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| item.id.chars().take(12).collect())
}

pub(super) fn unraid_ports(ports: &[UnraidContainerPort]) -> Vec<String> {
    let mut formatted: Vec<String> = ports
        .iter()
        .filter(|port| port.private_port > 0 || port.public_port > 0)
        .map(|port| {
            let kind = if port.port_type.trim().is_empty() {
                "tcp".to_owned()
            } else {
                port.port_type.trim().to_ascii_lowercase()
            };
            if port.public_port == 0 {
                format!("{}/{kind}", port.private_port)
            } else {
                format!("{}:{}/{kind}", port.public_port, port.private_port)
            }
        })
        .collect();
    formatted.sort();
    formatted.dedup();
    formatted
}

fn live_unraid(connector_id: &str, item: UnraidContainer) -> LiveContainer {
    let name = unraid_container_name(&item);
    let ports = unraid_ports(&item.ports);
    LiveContainer {
        stack: None,
        record: ContainerRecord {
            summary: ContainerSummary {
                id: item.id,
                host_asset_id: connector_id.to_owned(),
                name,
                image: item.image,
                state: item.state.trim().to_ascii_lowercase(),
                status: item.status,
                ports,
            },
            connector_id: Some(connector_id.to_owned()),
            can_control: true,
        },
    }
}

fn live(connector_id: &str, item: DockerContainer) -> LiveContainer {
    let name = item
        .names
        .first()
        .map(|name| name.trim_start_matches('/').to_owned())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| item.id.chars().take(12).collect());
    let mut ports: Vec<String> = item.ports.iter().map(port_text).collect();
    ports.sort();
    ports.dedup();
    LiveContainer {
        stack: item
            .labels
            .get(COMPOSE_PROJECT_LABEL)
            .filter(|project| !project.trim().is_empty())
            .cloned(),
        record: ContainerRecord {
            summary: ContainerSummary {
                id: item.id,
                host_asset_id: connector_id.to_owned(),
                name,
                image: item.image,
                state: item.state,
                status: item.status,
                ports,
            },
            connector_id: Some(connector_id.to_owned()),
            can_control: true,
        },
    }
}

fn port_text(port: &ContainerPort) -> String {
    let kind = if port.port_type.is_empty() {
        "tcp"
    } else {
        &port.port_type
    };
    if port.public_port == 0 {
        format!("{}/{kind}", port.private_port)
    } else {
        format!("{}:{}/{kind}", port.public_port, port.private_port)
    }
}

pub(crate) fn list_error(host: &str, err: &ConnectorError) -> String {
    match err {
        ConnectorError::Unauthorized => format!("{host} refused the sign-in."),
        ConnectorError::Timeout | ConnectorError::Transport(_) => format!("No answer from {host}."),
        ConnectorError::Tls(_) => format!("No secure connection to {host}."),
        _ => format!("{host} could not list its containers."),
    }
}

fn action_error(
    host: &str,
    label: &str,
    action: ContainerAction,
    err: &ConnectorError,
) -> ApiError {
    match err {
        ConnectorError::HttpStatus { status: 304, .. } => ApiError::conflict(match action {
            ContainerAction::Stop => format!("{label} is already stopped."),
            _ => format!("{label} is already running."),
        }),
        ConnectorError::HttpStatus { status: 404, .. } => {
            ApiError::not_found(format!("{label} does not exist on {host}."))
        }
        _ => refusal(host, &format!("{} {label}", action.as_str()), err),
    }
}

/// Says why `host` did not do something, in Docker's own words. `what` follows "could not".
pub(super) fn refusal(host: &str, what: &str, err: &ConnectorError) -> ApiError {
    let ConnectorError::HttpStatus { status, message } = err else {
        return match err {
            ConnectorError::InvalidContainerId(message)
            | ConnectorError::InvalidResourceId(message) => ApiError::bad_request(message),
            ConnectorError::Timeout => ApiError::gateway_timeout(format!("No answer from {host}.")),
            ConnectorError::Transport(_)
            | ConnectorError::Tls(_)
            | ConnectorError::Unauthorized => ApiError::bad_gateway(list_error(host, err)),
            _ => ApiError::bad_gateway(format!("{host} could not {what}.")),
        };
    };
    let reason = plain_reason(message);
    let text = if reason.is_empty() {
        format!("{host} could not {what}.")
    } else if reason.ends_with(['.', '!', '?']) {
        format!("{host} could not {what}: {reason}")
    } else {
        format!("{host} could not {what}: {reason}.")
    };
    match status {
        400 => ApiError::bad_request(text),
        409 => ApiError::conflict(text),
        _ => ApiError::bad_gateway(text),
    }
}
