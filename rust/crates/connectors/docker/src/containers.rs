//! What the Hub asks of one container besides start, stop and restart.

use std::time::Duration;

use http::Method;
use serde::Deserialize;
use serde_json::{Map, Value, json};
use url::Url;

use crate::container_logs::{LogRequest, LogStream};
use crate::details::{ContainerDetails, ContainerUsage};
use crate::docker::{DockerClient, validate_container_id};
use crate::{ConnectorError, MAX_RESPONSE_BYTES, join_url, open, read_body_bounded};

/// Docker measures CPU for one to two seconds before it answers.
const USAGE_TIMEOUT: Duration = Duration::from_secs(10);
/// Docker's own short ID, which is the host name of a container that was given none.
const SHORT_ID: usize = 12;

/// The name of a network and how the container is connected to it.
type Endpoint = (String, Value);

/// A container in the form that Docker takes to create one, and the networks to connect
/// afterwards, because older versions of Docker take only one at first.
#[derive(Clone, PartialEq)]
pub struct Recreation {
    pub(crate) body: Value,
    pub(crate) more_networks: Vec<Endpoint>,
}

#[derive(Deserialize)]
struct Created {
    #[serde(rename = "Id")]
    id: String,
}

impl DockerClient {
    pub(crate) fn target(&self, path: &str, query: &[(&str, &str)]) -> Result<Url, ConnectorError> {
        let mut target = join_url(&self.base_url, path)?;
        if !query.is_empty() {
            target.query_pairs_mut().extend_pairs(query);
        }
        Ok(target)
    }

    pub(crate) async fn call(
        &self,
        method: Method,
        target: &Url,
        json: Option<&Value>,
    ) -> Result<Vec<u8>, ConnectorError> {
        let json = json.map(serde_json::to_vec).transpose()?;
        let work = async {
            let answer = open(&self.http, method, target, self.key(), json).await?;
            read_body_bounded(answer.into_body(), MAX_RESPONSE_BYTES).await
        };
        tokio::time::timeout(self.timeout, work)
            .await
            .map_err(|_| ConnectorError::Timeout)?
    }

    /// Reads everything Docker knows about a container, with its environment.
    pub async fn container(&self, id: &str) -> Result<ContainerDetails, ConnectorError> {
        let id = validate_container_id(id)?;
        let target = self.target(&format!("containers/{id}/json"), &[])?;
        ContainerDetails::read(&self.call(Method::GET, &target, None).await?)
    }

    /// Measures CPU and memory. `None` when the container does not run.
    pub async fn container_usage(
        &self,
        id: &str,
    ) -> Result<Option<ContainerUsage>, ConnectorError> {
        let id = validate_container_id(id)?;
        let path = format!("containers/{id}/stats");
        let target = self.target(&path, &[("stream", "false")])?;
        let client = self.clone().with_timeout(USAGE_TIMEOUT);
        ContainerUsage::read(&client.call(Method::GET, &target, None).await?)
    }

    /// Opens the output of a container. `tty` comes from [`ContainerDetails::tty`].
    pub async fn container_logs(
        &self,
        id: &str,
        tty: bool,
        request: LogRequest,
    ) -> Result<LogStream, ConnectorError> {
        let id = validate_container_id(id)?;
        let tail = request.tail.to_string();
        let since = request.since_unix.unwrap_or_default().to_string();
        let query = [
            ("stdout", "true"),
            ("stderr", "true"),
            ("timestamps", "true"),
            ("follow", if request.follow { "true" } else { "false" }),
            ("tail", tail.as_str()),
            ("since", since.as_str()),
        ];
        let target = self.target(&format!("containers/{id}/logs"), &query)?;
        let answer = open(&self.http, Method::GET, &target, self.key(), None);
        let answer = tokio::time::timeout(self.timeout, answer)
            .await
            .map_err(|_| ConnectorError::Timeout)??;
        Ok(LogStream::new(answer.into_body(), tty))
    }

    /// Creates a container and returns its ID. It does not run yet.
    pub async fn create_container(
        &self,
        name: &str,
        body: &Value,
    ) -> Result<String, ConnectorError> {
        let target = self.target("containers/create", &[("name", name)])?;
        let answer = self.call(Method::POST, &target, Some(body)).await?;
        let created: Created = serde_json::from_slice(&answer)?;
        validate_container_id(&created.id)?;
        Ok(created.id)
    }

    /// Creates a container like another one, on all of its networks. Removes it again when a
    /// network refuses it.
    pub async fn create_again(
        &self,
        name: &str,
        like: &Recreation,
    ) -> Result<String, ConnectorError> {
        let id = self.create_container(name, &like.body).await?;
        for (network, endpoint) in &like.more_networks {
            let connected = self.connect_network(network, &id, endpoint).await;
            if let Err(err) = connected {
                let _ = self.remove_container(&id, true).await;
                return Err(err);
            }
        }
        Ok(id)
    }

    async fn connect_network(
        &self,
        network: &str,
        id: &str,
        endpoint: &Value,
    ) -> Result<(), ConnectorError> {
        let mut target = self.target("networks/", &[])?;
        // The name comes from Docker, and `push` encodes what a path cannot hold.
        if let Ok(mut path) = target.path_segments_mut() {
            path.pop_if_empty().push(network).push("connect");
        }
        let body = json!({"Container": id, "EndpointConfig": endpoint});
        self.call(Method::POST, &target, Some(&body)).await?;
        Ok(())
    }

    /// Removes a container. Its volumes stay. `force` stops it first.
    pub async fn remove_container(&self, id: &str, force: bool) -> Result<(), ConnectorError> {
        let id = validate_container_id(id)?;
        let query = [("force", if force { "true" } else { "false" })];
        let target = self.target(&format!("containers/{id}"), &query)?;
        self.call(Method::DELETE, &target, None).await?;
        Ok(())
    }

    pub async fn rename_container(&self, id: &str, name: &str) -> Result<(), ConnectorError> {
        let id = validate_container_id(id)?;
        let target = self.target(&format!("containers/{id}/rename"), &[("name", name)])?;
        self.call(Method::POST, &target, None).await?;
        Ok(())
    }
}

impl ContainerDetails {
    /// The same container on another image, called `image`.
    ///
    /// Docker mixes the settings of the old image into those of the container. `old_image` is
    /// the `Config` of that image: what is equal there is left out, so the new image decides.
    /// Data in volumes without a name stays, because the new container uses the same volumes.
    pub fn on_new_image(&self, image: &str, old_image: &Value) -> Recreation {
        let mut config = object(&self.raw["Config"]);
        drop_image_settings(&mut config, old_image);
        config.insert("Image".to_owned(), json!(image));
        let own_host_name = config.get("Hostname").and_then(Value::as_str);
        let given = own_host_name.is_some_and(|name| !self.id.starts_with(name));
        if !given || self.network_mode.starts_with("container:") {
            config.remove("Hostname");
        }

        let mut host = object(&self.raw["HostConfig"]);
        // Docker publishes a port only when it is also exposed.
        let published = host.get("PortBindings").and_then(Value::as_object);
        let published: Vec<_> = published
            .into_iter()
            .flatten()
            .map(|(port, _)| port)
            .collect();
        if !published.is_empty() {
            let mut exposed = config.get("ExposedPorts").map(object).unwrap_or_default();
            exposed.extend(published.into_iter().map(|port| (port.clone(), json!({}))));
            config.insert("ExposedPorts".to_owned(), Value::Object(exposed));
        }
        let binds = self.volumes_without_a_name(&host);
        if !binds.is_empty() {
            let known = host.get("Binds").and_then(Value::as_array).cloned();
            let mut all = known.unwrap_or_default();
            all.extend(binds.into_iter().map(Value::String));
            host.insert("Binds".to_owned(), Value::Array(all));
        }
        config.insert("HostConfig".to_owned(), Value::Object(host));

        let (first, networks) = self.own_networks();
        if let Some((name, endpoint)) = first {
            let endpoints = Map::from_iter([(name, endpoint)]);
            let networking = json!({"EndpointsConfig": endpoints});
            config.insert("NetworkingConfig".to_owned(), networking);
        }
        Recreation {
            body: Value::Object(config),
            more_networks: networks,
        }
    }

    fn volumes_without_a_name(&self, host: &Map<String, Value>) -> Vec<String> {
        let list = |key: &str| host.get(key).and_then(Value::as_array).cloned();
        let binds = list("Binds").unwrap_or_default();
        let mounts = list("Mounts").unwrap_or_default();
        let is_set = |path: &str| {
            let bound = binds.iter().filter_map(Value::as_str);
            let mut bound = bound.filter_map(|bind| bind.split(':').nth(1));
            bound.any(|target| target == path) || mounts.iter().any(|mount| mount["Target"] == path)
        };
        let volumes = self.mounts.iter().filter(|mount| mount.kind == "volume");
        volumes
            .filter(|mount| !mount.name.is_empty() && !is_set(&mount.destination))
            .map(|mount| {
                let mode = if mount.writable { "rw" } else { "ro" };
                format!("{}:{}:{mode}", mount.name, mount.destination)
            })
            .collect()
    }

    /// The network that the container starts with, and the others.
    fn own_networks(&self) -> (Option<Endpoint>, Vec<Endpoint>) {
        let mode = self.network_mode.as_str();
        if matches!(mode, "host" | "none") || mode.starts_with("container:") {
            return (None, Vec::new());
        }
        let networks = self.raw["NetworkSettings"]["Networks"].as_object();
        let (mut first, mut others) = (None, Vec::new());
        for (name, network) in networks.into_iter().flatten() {
            // Docker connects its own network when no other is named.
            if name == "bridge" && matches!(mode, "" | "default" | "bridge") {
                continue;
            }
            let mut endpoint = Map::new();
            for key in ["IPAMConfig", "Links", "DriverOpts", "GwPriority"] {
                if !network[key].is_null() {
                    endpoint.insert(key.to_owned(), network[key].clone());
                }
            }
            let aliases = network["Aliases"].as_array().into_iter().flatten();
            let aliases: Vec<&Value> = aliases
                .filter(|alias| alias.as_str() != self.id.get(..SHORT_ID))
                .collect();
            if !aliases.is_empty() {
                endpoint.insert("Aliases".to_owned(), json!(aliases));
            }
            let network_and_endpoint = (name.clone(), Value::Object(endpoint));
            if name == mode || network["NetworkID"] == mode {
                first = Some(network_and_endpoint);
            } else {
                others.push(network_and_endpoint);
            }
        }
        (first, others)
    }
}

fn object(value: &Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

fn drop_image_settings(config: &mut Map<String, Value>, image: &Value) {
    let same = |config: &Map<String, Value>, key: &str| config.get(key) == Some(&image[key]);
    let same_start = same(config, "Entrypoint");
    // A command of its own goes with the entry point that it was written for.
    if same_start && same(config, "Cmd") {
        config.remove("Cmd");
    }
    if same_start {
        config.remove("Entrypoint");
    }
    for key in ["WorkingDir", "User", "Healthcheck", "StopSignal", "Shell"] {
        if same(config, key) {
            config.remove(key);
        }
    }
    if let Some(env) = config.get_mut("Env").and_then(Value::as_array_mut) {
        let from_image = image["Env"].as_array();
        env.retain(|line| !from_image.is_some_and(|image| image.contains(line)));
    }
    for key in ["Labels", "Volumes", "ExposedPorts"] {
        if let Some(own) = config.get_mut(key).and_then(Value::as_object_mut) {
            own.retain(|name, value| image[key].get(name) != Some(value));
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use crate::ContainerDetails;

    /// Risk: an update loses the data, the second network or a setting of the container, or
    /// pins what the old image decided, such as its version in the environment.
    #[test]
    fn a_container_keeps_its_own_settings_and_leaves_the_rest_to_the_new_image() {
        let id = "aaaaaaaaaaaabbbb";
        let inspect = json!({
            "Id": id, "Name": "/web", "Image": "sha256:1",
            "Config": {
                "Hostname": "aaaaaaaaaaaa", "Image": "web:1", "WorkingDir": "/app",
                "Env": ["TOKEN=secret", "WEB_VERSION=1"], "Cmd": ["serve"], "Entrypoint": ["/run"],
                "Labels": {"team": "home", "version": "1"},
                "ExposedPorts": {"80/tcp": {}, "9000/tcp": {}}
            },
            "HostConfig": {
                "Binds": ["/srv/web:/data"], "NetworkMode": "front",
                "PortBindings": {"80/tcp": [{"HostIp": "", "HostPort": "8080"}]},
                "RestartPolicy": {"Name": "always", "MaximumRetryCount": 0}
            },
            "Mounts": [
                {"Type": "bind", "Source": "/srv/web", "Destination": "/data", "RW": true},
                {"Type": "volume", "Name": "f00d", "Destination": "/var/lib/web", "RW": true}
            ],
            "NetworkSettings": {"Networks": {
                "back": {"NetworkID": "n2", "Aliases": ["aaaaaaaaaaaa"], "IPAddress": "10.0.0.2"},
                "front": {"NetworkID": "n1", "Aliases": ["aaaaaaaaaaaa", "web"],
                    "IPAMConfig": {"IPv4Address": "10.1.0.9"}}
            }}
        });
        let image = json!({
            "WorkingDir": "/app", "Env": ["WEB_VERSION=1"], "Cmd": ["help"],
            "Entrypoint": ["/run"], "Labels": {"version": "1"},
            "ExposedPorts": {"80/tcp": {}, "9000/tcp": {}}
        });
        let details = ContainerDetails::read(inspect.to_string().as_bytes()).expect("details");
        assert!(!format!("{:?}", details.environment).contains("secret"));
        let again = details.on_new_image("web:1", &image);
        assert_eq!(
            again.body,
            json!({
                "Image": "web:1", "Env": ["TOKEN=secret"], "Cmd": ["serve"],
                "Labels": {"team": "home"}, "ExposedPorts": {"80/tcp": {}},
                "HostConfig": {
                    "Binds": ["/srv/web:/data", "f00d:/var/lib/web:rw"], "NetworkMode": "front",
                    "PortBindings": {"80/tcp": [{"HostIp": "", "HostPort": "8080"}]},
                    "RestartPolicy": {"Name": "always", "MaximumRetryCount": 0}
                },
                "NetworkingConfig": {"EndpointsConfig": {"front": {
                    "Aliases": ["web"], "IPAMConfig": {"IPv4Address": "10.1.0.9"}}}}
            })
        );
        assert_eq!(again.more_networks, [("back".to_owned(), json!({}))]);
    }
}
