//! The Docker environments of the connected Portainer servers, for the list of containers.

use labtether_connector_docker::DockerClient;

use super::Connections;

/// A Docker API, with its ID and its name.
type DockerHost = (String, String, DockerClient);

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
}
