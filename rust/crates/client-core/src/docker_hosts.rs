//! Docker hosts that the Hub asks for containers: list, test, add and remove.

use std::fmt;

use http::Method;
use serde::{Deserialize, Serialize};

use crate::endpoints::validate_path_segment;
use crate::{ClientError, HubClient};

const PATH: &str = "api/v2/connectors/docker";

/// A Docker host from `GET /api/v2/connectors/docker`. The client key is never in it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DockerHostRecord {
    /// The `connector_id` of its containers.
    pub id: String,
    pub name: String,
    /// For example `tcp://docker01:2375`.
    pub address: String,
    pub tls: bool,
    pub has_client_certificate: bool,
    pub created_by: String,
    pub created_unix: i64,
    /// Whether it answered the last time. `None` when it was not asked yet.
    pub reachable: Option<bool>,
    pub error: Option<String>,
    pub checked_unix: Option<i64>,
}

/// What a test of a Docker host found.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DockerHostTest {
    pub ok: bool,
    pub docker_version: Option<String>,
    pub container_count: Option<usize>,
    pub error: Option<String>,
}

/// A Docker host to test or add. The files are PEM text.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct NewDockerHost {
    pub name: String,
    pub address: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ca_cert_pem: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub client_cert_pem: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub client_key_pem: Option<String>,
}

impl fmt::Debug for NewDockerHost {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NewDockerHost")
            .field("name", &self.name)
            .field("address", &self.address)
            .finish_non_exhaustive()
    }
}

impl HubClient {
    pub async fn list_docker_hosts(&self) -> Result<Vec<DockerHostRecord>, ClientError> {
        self.send_json(Method::GET, PATH, Option::<&()>::None).await
    }

    /// Asks a host for its version and containers without saving it.
    pub async fn test_docker_host(
        &self,
        host: &NewDockerHost,
    ) -> Result<DockerHostTest, ClientError> {
        let path = format!("{PATH}/test");
        self.send_json(Method::POST, &path, Some(host)).await
    }

    /// Asks a saved host again.
    pub async fn test_saved_docker_host(&self, id: &str) -> Result<DockerHostTest, ClientError> {
        let path = format!(
            "{PATH}/{}/test",
            validate_path_segment(id, "Docker host id")?
        );
        self.send_json(Method::POST, &path, Option::<&()>::None)
            .await
    }

    /// Checks a host and saves it when it answers.
    pub async fn add_docker_host(
        &self,
        host: &NewDockerHost,
    ) -> Result<DockerHostRecord, ClientError> {
        self.send_json(Method::POST, PATH, Some(host)).await
    }

    pub async fn remove_docker_host(&self, id: &str) -> Result<(), ClientError> {
        self.remove("connectors/docker", id).await
    }
}
