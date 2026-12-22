//! One container as Docker describes it, in the form that a person reads.

use std::collections::BTreeMap;

use serde::Deserialize;
use serde_json::Value;

use crate::ConnectorError;
use crate::models::DockerContainerState;

/// One `NAME=value` of a container. The value can be a password.
#[derive(Clone, PartialEq, Eq)]
pub struct EnvVariable {
    pub name: String,
    pub value: String,
}

impl std::fmt::Debug for EnvVariable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EnvVariable")
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct MountPoint {
    #[serde(rename = "Type", default)]
    pub kind: String,
    /// Name of a volume. Empty for a folder of the host.
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub destination: String,
    #[serde(rename = "RW", default)]
    pub writable: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetworkAttachment {
    pub name: String,
    pub address: String,
}

/// What `GET /containers/{id}/json` says. `raw` is the whole answer and holds the environment.
#[derive(Clone)]
pub struct ContainerDetails {
    pub id: String,
    pub name: String,
    /// The name that the container was created from, such as `nginx:1.29`.
    pub image: String,
    /// The image that it runs, such as `sha256:…`.
    pub image_id: String,
    pub created: String,
    pub state: DockerContainerState,
    /// `healthy`, `unhealthy` or `starting`. Empty when the image has no health check.
    pub health: String,
    pub restart_count: i64,
    pub restart_policy: String,
    pub network_mode: String,
    pub privileged: bool,
    /// Docker removes the container when it stops.
    pub auto_remove: bool,
    /// Its output is a terminal, so it comes without a mark for each stream.
    pub tty: bool,
    pub command: Vec<String>,
    /// `8080:80/tcp` when published, `80/tcp` when not.
    pub ports: Vec<String>,
    pub mounts: Vec<MountPoint>,
    pub networks: Vec<NetworkAttachment>,
    pub environment: Vec<EnvVariable>,
    pub labels: BTreeMap<String, String>,
    pub(crate) raw: Value,
}

impl ContainerDetails {
    pub(crate) fn read(body: &[u8]) -> Result<Self, ConnectorError> {
        let raw: Value = serde_json::from_slice(body)?;
        let state = &raw["State"];
        let host = &raw["HostConfig"];
        let config = &raw["Config"];
        let text = |value: &Value| value.as_str().unwrap_or_default().to_owned();
        let known: Option<DockerContainerState> = Option::deserialize(state)?;
        let mounts: Option<Vec<MountPoint>> = Option::deserialize(&raw["Mounts"])?;
        let labels: Option<BTreeMap<String, String>> = Option::deserialize(&config["Labels"])?;
        let networks = raw["NetworkSettings"]["Networks"].as_object();
        let networks = networks.into_iter().flatten().map(|(name, network)| {
            let v4 = text(&network["IPAddress"]);
            let address = if v4.is_empty() {
                text(&network["GlobalIPv6Address"])
            } else {
                v4
            };
            let name = name.clone();
            NetworkAttachment { name, address }
        });
        let id = raw["Id"].as_str().filter(|id| !id.is_empty());
        let id = id.map(str::to_owned).ok_or_else(|| {
            use serde::de::Error;
            ConnectorError::Decode(serde_json::Error::custom("no container ID"))
        })?;
        Ok(Self {
            id,
            name: text(&raw["Name"]).trim_start_matches('/').to_owned(),
            image: text(&config["Image"]),
            image_id: text(&raw["Image"]),
            created: text(&raw["Created"]),
            state: known.unwrap_or_else(|| DockerContainerState {
                status: String::new(),
                running: false,
                paused: false,
                restarting: false,
                oom_killed: false,
                exit_code: 0,
                error: String::new(),
                started_at: String::new(),
                finished_at: String::new(),
            }),
            health: text(&state["Health"]["Status"]).replace("none", ""),
            restart_count: raw["RestartCount"].as_i64().unwrap_or_default(),
            restart_policy: text(&host["RestartPolicy"]["Name"]),
            network_mode: text(&host["NetworkMode"]),
            privileged: host["Privileged"].as_bool().unwrap_or_default(),
            auto_remove: host["AutoRemove"].as_bool().unwrap_or_default(),
            tty: config["Tty"].as_bool().unwrap_or_default(),
            command: strings(&raw["Args"], text(&raw["Path"])),
            ports: ports(&raw),
            mounts: mounts.unwrap_or_default(),
            networks: networks.collect(),
            environment: environment(&config["Env"]),
            labels: labels.unwrap_or_default(),
            raw,
        })
    }
}

fn strings(args: &Value, first: String) -> Vec<String> {
    let args = args.as_array().into_iter().flatten();
    let args = args.filter_map(Value::as_str).map(str::to_owned);
    let first = Some(first).filter(|first| !first.is_empty());
    first.into_iter().chain(args).collect()
}

fn environment(list: &Value) -> Vec<EnvVariable> {
    let list = list.as_array().into_iter().flatten();
    list.filter_map(Value::as_str)
        .map(|line| {
            let (name, value) = line.split_once('=').unwrap_or((line, ""));
            EnvVariable {
                name: name.to_owned(),
                value: value.to_owned(),
            }
        })
        .collect()
}

/// What is published now, or what would be when the container is stopped.
fn ports(raw: &Value) -> Vec<String> {
    let live = raw["NetworkSettings"]["Ports"].as_object();
    let asked = raw["HostConfig"]["PortBindings"].as_object();
    let shown = live.filter(|ports| !ports.is_empty()).or(asked);
    let mut out = Vec::new();
    for (inside, outside) in shown.into_iter().flatten() {
        let hosts: Vec<_> = outside.as_array().into_iter().flatten().collect();
        if hosts.is_empty() {
            out.push(inside.clone());
        }
        for host in hosts {
            let port = host["HostPort"].as_str().unwrap_or_default();
            let address = host["HostIp"].as_str().unwrap_or_default();
            out.push(match address {
                "" | "0.0.0.0" | "::" => format!("{port}:{inside}"),
                _ if address.contains(':') => format!("[{address}]:{port}:{inside}"),
                _ => format!("{address}:{port}:{inside}"),
            });
        }
    }
    out.sort();
    out.dedup();
    out
}

/// CPU and memory that a running container uses.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ContainerUsage {
    /// 100 is one whole core.
    pub cpu_percent: f64,
    pub memory_bytes: u64,
    /// The memory of the host when the container has no limit of its own.
    pub memory_limit_bytes: u64,
}

impl ContainerUsage {
    /// `None` when the container does not run.
    pub(crate) fn read(body: &[u8]) -> Result<Option<Self>, ConnectorError> {
        let raw: Value = serde_json::from_slice(body)?;
        let number = |value: &Value| value.as_u64().unwrap_or_default();
        let memory = &raw["memory_stats"];
        let (now, before) = (&raw["cpu_stats"], &raw["precpu_stats"]);
        let Some(system) = now["system_cpu_usage"].as_u64() else {
            return Ok(None);
        };
        let used = number(&now["cpu_usage"]["total_usage"])
            .saturating_sub(number(&before["cpu_usage"]["total_usage"]));
        let passed = system.saturating_sub(number(&before["system_cpu_usage"]));
        let cores = number(&now["online_cpus"]).max(1);
        let cpu_percent = if passed == 0 {
            0.0
        } else {
            used as f64 / passed as f64 * cores as f64 * 100.0
        };
        // Docker's own `stats` leaves out what the kernel can drop at any time.
        let cached = &memory["stats"];
        let cached = cached["inactive_file"]
            .as_u64()
            .or_else(|| cached["total_inactive_file"].as_u64());
        Ok(Some(Self {
            cpu_percent,
            memory_bytes: number(&memory["usage"]).saturating_sub(cached.unwrap_or_default()),
            memory_limit_bytes: number(&memory["limit"]),
        }))
    }
}
