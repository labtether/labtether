//! What the agent counts for the people at this device: programs with a newer version and
//! containers that run. Both can take a while, so they are asked on a thread that may wait.

use std::sync::Arc;
use std::time::Duration;

use labtether_agent_config::{DockerMode, Settings};
use labtether_agent_platform::own_status::Packages;
use labtether_agent_security::CommandPolicy;
use labtether_agent_security::outbound::Outbound;

use crate::Commands;
use crate::docker::engine::running_containers;
use crate::docker::transport::EngineEndpoint;
use crate::packages::count_updates;

const DOCKER_LIMIT: Duration = Duration::from_secs(10);

/// What can be counted on this device.
pub struct OwnCounts {
    policy: Arc<CommandPolicy>,
    docker: Option<EngineEndpoint>,
}

impl OwnCounts {
    pub fn new(settings: &Settings, commands: &Commands) -> Self {
        let outbound = Outbound::new(&settings.web_services.proxy.outbound);
        let docker = (settings.docker.mode != DockerMode::Off)
            .then(|| EngineEndpoint::parse(&settings.docker.endpoint, &outbound).ok())
            .flatten();
        Self {
            policy: Arc::clone(&commands.policy),
            docker,
        }
    }

    /// `None` where nothing looks after programs, or where it gave no answer.
    pub fn packages(&self) -> Option<Packages> {
        count_updates(&self.policy)
    }

    /// `None` without a Docker that answers.
    pub fn containers_running(&self) -> Option<u32> {
        let docker = self.docker.as_ref().filter(|it| it.exists_if_unix())?;
        running_containers(docker, DOCKER_LIMIT)
    }
}
