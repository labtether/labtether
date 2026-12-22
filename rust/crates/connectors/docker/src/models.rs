//! Typed request and response models for Docker Engine and Portainer APIs.

use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize};

use crate::ConnectorError;

fn null_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

/// Allowed lifecycle actions on a Docker container.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ContainerAction {
    Start,
    Stop,
    Restart,
}

impl ContainerAction {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Start => "start",
            Self::Stop => "stop",
            Self::Restart => "restart",
        }
    }
}

impl fmt::Display for ContainerAction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for ContainerAction {
    type Err = ConnectorError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value.trim() {
            "start" => Ok(Self::Start),
            "stop" => Ok(Self::Stop),
            "restart" => Ok(Self::Restart),
            _ => Err(ConnectorError::InvalidAction(
                "expected start, stop, or restart".to_owned(),
            )),
        }
    }
}

/// Answer of `GET /version`. Only Docker and compatible servers name an API version.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct DockerVersion {
    #[serde(rename = "Version")]
    pub version: String,
    #[serde(rename = "ApiVersion")]
    pub api_version: String,
}

/// Port mapping exposed by a Docker container.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContainerPort {
    #[serde(rename = "IP", default)]
    pub ip: String,
    #[serde(rename = "PrivatePort", default)]
    pub private_port: u16,
    #[serde(rename = "PublicPort", default)]
    pub public_port: u16,
    #[serde(rename = "Type", default)]
    pub port_type: String,
}

/// Summary of a container returned by `GET /containers/json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DockerContainer {
    #[serde(rename = "Id")]
    pub id: String,
    #[serde(rename = "Names", default, deserialize_with = "null_default")]
    pub names: Vec<String>,
    #[serde(rename = "Image", default)]
    pub image: String,
    #[serde(rename = "ImageID", default)]
    pub image_id: String,
    #[serde(rename = "State", default)]
    pub state: String,
    #[serde(rename = "Status", default)]
    pub status: String,
    #[serde(rename = "Created", default)]
    pub created: i64,
    #[serde(rename = "Ports", default, deserialize_with = "null_default")]
    pub ports: Vec<ContainerPort>,
    #[serde(rename = "Labels", default, deserialize_with = "null_default")]
    pub labels: BTreeMap<String, String>,
}

/// Runtime state block inside `GET /containers/{id}/json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DockerContainerState {
    #[serde(rename = "Status", default)]
    pub status: String,
    #[serde(rename = "Running", default)]
    pub running: bool,
    #[serde(rename = "Paused", default)]
    pub paused: bool,
    #[serde(rename = "Restarting", default)]
    pub restarting: bool,
    #[serde(rename = "OOMKilled", default)]
    pub oom_killed: bool,
    #[serde(rename = "ExitCode", default)]
    pub exit_code: i64,
    #[serde(rename = "Error", default)]
    pub error: String,
    #[serde(rename = "StartedAt", default)]
    pub started_at: String,
    #[serde(rename = "FinishedAt", default)]
    pub finished_at: String,
}

/// Non-secret container config fields from `GET /containers/{id}/json`.
///
/// Environment variables are intentionally omitted so secrets are not exposed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DockerContainerConfig {
    #[serde(rename = "Hostname", default)]
    pub hostname: String,
    #[serde(rename = "Image", default)]
    pub image: String,
    #[serde(rename = "Labels", default, deserialize_with = "null_default")]
    pub labels: BTreeMap<String, String>,
}

/// Detailed container metadata returned by `GET /containers/{id}/json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DockerContainerInspect {
    #[serde(rename = "Id")]
    pub id: String,
    #[serde(rename = "Name", default)]
    pub name: String,
    #[serde(rename = "Created", default)]
    pub created: String,
    #[serde(rename = "Image", default)]
    pub image: String,
    #[serde(rename = "State", default)]
    pub state: Option<DockerContainerState>,
    #[serde(rename = "Config", default)]
    pub config: Option<DockerContainerConfig>,
    #[serde(rename = "RestartCount", default)]
    pub restart_count: i64,
}

/// Image record returned by `GET /images/json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DockerImage {
    #[serde(rename = "Id")]
    pub id: String,
    #[serde(rename = "RepoTags", default, deserialize_with = "null_default")]
    pub repo_tags: Vec<String>,
    #[serde(rename = "RepoDigests", default, deserialize_with = "null_default")]
    pub repo_digests: Vec<String>,
    #[serde(rename = "Size", default)]
    pub size: i64,
    #[serde(rename = "Created", default)]
    pub created: i64,
    #[serde(rename = "Labels", default, deserialize_with = "null_default")]
    pub labels: BTreeMap<String, String>,
}

/// Portainer environment returned by `GET /api/endpoints`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortainerEndpoint {
    #[serde(rename = "Id")]
    pub id: i64,
    #[serde(rename = "Name", default)]
    pub name: String,
    #[serde(rename = "Type", default)]
    pub endpoint_type: i64,
    #[serde(rename = "URL", default)]
    pub url: String,
    #[serde(rename = "Status", default)]
    pub status: i64,
    /// Whether an edge agent has checked in lately. `status` says nothing about those.
    #[serde(rename = "Heartbeat", default)]
    pub heartbeat: bool,
    /// Unix time of the last check-in of an edge agent.
    #[serde(rename = "LastCheckInDate", default)]
    pub last_check_in_unix: i64,
}

impl PortainerEndpoint {
    /// Whether an edge agent on the machine calls Portainer, instead of Portainer calling it.
    pub const fn is_edge(&self) -> bool {
        matches!(self.endpoint_type, 4 | 7)
    }

    /// Whether Portainer passes on the Docker API of this environment.
    pub const fn is_docker(&self) -> bool {
        matches!(self.endpoint_type, 1 | 2 | 4)
    }

    pub const fn is_up(&self) -> bool {
        if self.is_edge() {
            self.heartbeat
        } else {
            self.status == 1
        }
    }
}

/// Answer of `GET /api/system/status`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortainerStatus {
    #[serde(rename = "Version")]
    pub version: String,
}

/// Repository metadata attached to a Git-backed Portainer stack.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortainerStackGitConfig {
    #[serde(rename = "URL", default)]
    pub url: String,
}

/// Portainer stack metadata returned by `GET /api/stacks` and `GET /api/stacks/{id}`.
///
/// Stack `Env` entries are intentionally omitted so secret values are never returned.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortainerStack {
    #[serde(rename = "Id")]
    pub id: i64,
    #[serde(rename = "Name", default)]
    pub name: String,
    #[serde(rename = "Type", default)]
    pub stack_type: i64,
    #[serde(rename = "EndpointId", default)]
    pub endpoint_id: i64,
    #[serde(rename = "Status", default)]
    pub status: i64,
    #[serde(rename = "EntryPoint", default)]
    pub entry_point: String,
    #[serde(rename = "CreatedBy", default)]
    pub created_by: String,
    #[serde(rename = "GitConfig", default)]
    pub git_config: Option<PortainerStackGitConfig>,
}
