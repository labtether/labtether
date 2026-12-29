//! Private Docker registries saved on the Hub for image pulls and Compose stacks.

use std::fmt;

use http::Method;
use serde::{Deserialize, Serialize};

use crate::endpoints::validate_path_segment;
use crate::{ClientError, HubClient};

const PATH: &str = "api/v2/connectors/docker-registries";

/// A saved private Docker registry from `GET /api/v2/connectors/docker-registries`.
/// The password or access token is never returned.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DockerRegistryRecord {
    pub id: String,
    pub name: String,
    /// Normalized registry host, for example `ghcr.io` or `index.docker.io`.
    pub server: String,
    pub username: String,
    pub created_by: String,
    pub created_unix: i64,
    /// Why the Hub cannot read the saved password, if so.
    pub problem: Option<String>,
}

/// Request body to save or update a private Docker registry.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct NewDockerRegistry {
    pub name: String,
    pub server: String,
    pub username: String,
    /// Required when adding; omit or leave empty on update to keep the existing secret.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub password: Option<String>,
}

impl fmt::Debug for NewDockerRegistry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NewDockerRegistry")
            .field("name", &self.name)
            .field("server", &self.server)
            .field("username", &self.username)
            .field("has_password", &self.password.is_some())
            .finish_non_exhaustive()
    }
}

impl HubClient {
    pub async fn list_docker_registries(&self) -> Result<Vec<DockerRegistryRecord>, ClientError> {
        self.send_json(Method::GET, PATH, Option::<&()>::None).await
    }

    pub async fn add_docker_registry(
        &self,
        registry: &NewDockerRegistry,
    ) -> Result<DockerRegistryRecord, ClientError> {
        self.send_json(Method::POST, PATH, Some(registry)).await
    }

    pub async fn update_docker_registry(
        &self,
        id: &str,
        registry: &NewDockerRegistry,
    ) -> Result<DockerRegistryRecord, ClientError> {
        let path = format!(
            "{PATH}/{}",
            validate_path_segment(id, "Docker registry id")?
        );
        self.send_json(Method::PUT, &path, Some(registry)).await
    }

    pub async fn remove_docker_registry(&self, id: &str) -> Result<(), ClientError> {
        self.remove("connectors/docker-registries", id).await
    }
}
