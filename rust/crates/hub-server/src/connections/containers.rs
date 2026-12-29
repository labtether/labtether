//! The Docker environments of connected Portainer and Unraid servers, for the list of containers.

use labtether_connector_docker::{ContainerAction, DockerClient};
use labtether_connector_storage::{UnraidContainer, UnraidContainerAction};
use labtether_hub_db::unix_now;

use super::Connections;
use super::access::Failure;
use super::inventory::UnraidContainerHost;
use crate::http_util::ApiError;

/// A Docker API, with its ID and its name.
type DockerHost = (String, String, DockerClient);

const fn unraid_container_action(action: ContainerAction) -> UnraidContainerAction {
    match action {
        ContainerAction::Start => UnraidContainerAction::Start,
        ContainerAction::Stop => UnraidContainerAction::Stop,
        ContainerAction::Restart => UnraidContainerAction::Restart,
    }
}

impl Connections {
    pub(crate) fn docker_environments(&self) -> Vec<DockerHost> {
        let mut clients = std::collections::BTreeMap::new();
        let environments = self.collector().inventory().environments();
        let hosts = environments.into_iter().filter_map(|(connection_id, it)| {
            let client = clients.entry(connection_id).or_insert_with_key(|id| {
                let (_, access) = self.access(id).ok()?;
                access.portainer().ok()
            });
            let docker = client.as_ref()?.docker(it.endpoint_id).ok()?;
            Some((it.asset_id, it.name, docker))
        });
        hosts.collect()
    }

    pub(crate) fn unraid_container_hosts(&self) -> Vec<UnraidContainerHost> {
        self.collector()
            .inventory()
            .unraid_container_hosts()
            .into_iter()
            .map(|(_, host)| host)
            .collect()
    }

    /// Looks up one discovered Unraid container by its host asset ID and container ID.
    pub(crate) fn unraid_container(
        &self,
        host_id: &str,
        container_id: &str,
    ) -> Option<(String, UnraidContainer)> {
        let hosts = self.collector().inventory().unraid_container_hosts();
        let (_, host) = hosts
            .into_iter()
            .find(|(_, host)| host.host_asset_id == host_id)?;
        let container = host
            .containers
            .into_iter()
            .find(|item| item.id == container_id || item.id.starts_with(container_id))?;
        Some((host.name, container))
    }

    /// Runs a start, stop, or restart mutation on an Unraid Docker container and refreshes state.
    pub(crate) async fn control_unraid_container(
        &self,
        host_id: &str,
        container_id: &str,
        action: ContainerAction,
    ) -> Result<String, ApiError> {
        let hosts = self.collector().inventory().unraid_container_hosts();
        let Some((connection_id, host)) = hosts
            .into_iter()
            .find(|(_, host)| host.host_asset_id == host_id)
        else {
            return Err(ApiError::not_found("This Unraid host does not exist."));
        };
        let (_, access) = self.access(&connection_id)?;
        access
            .check_target()
            .await
            .map_err(|problem| ApiError::bad_gateway(problem.why))?;
        let client = access
            .unraid()
            .map_err(|problem| ApiError::bad_gateway(problem.why))?;
        client
            .container_action(container_id, unraid_container_action(action))
            .await
            .map_err(|err| ApiError::bad_gateway(access.refused(&Failure::from(err)).why))?;
        self.collector()
            .poll_connection(&connection_id, unix_now())
            .await;
        Ok(host.name)
    }
}
