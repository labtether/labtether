//! A new container: read what a person asked for, fetch its image, create and start it.

use axum::Json;
use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use labtether_client_core::container_spec::{self, RESTART_POLICIES};
use labtether_client_core::containers::{ContainerChange, NewContainer};
use labtether_connector_docker::{
    ConnectorError, ContainerAction, DockerClient, ImageReference, PullProgress,
    RegistryCredentials,
};
use serde_json::{Map, Value, json};

use super::super::containers::ACTION_TIMEOUT;
use super::super::{ConnectorsApiState, MAX_REQUEST_BYTES, read_json_body, require_bearer};
use super::changes::Change;
use super::{ApiError, refusal};
use crate::access;
use crate::http_util::finish_or_continue;

/// Most ports, volumes or variables of one container.
const MAX_LINES: usize = 200;

/// A checked request, in the form that Docker takes.
#[derive(Debug)]
struct Wanted {
    name: String,
    image: ImageReference,
    body: Value,
    /// For the audit log, without the values of the environment.
    summary: String,
}

fn checked<T>(
    what: &str,
    lines: &[String],
    read: impl Fn(&str) -> Result<T, &'static str>,
) -> Result<Vec<T>, ApiError> {
    if lines.len() > MAX_LINES {
        let message = format!("A container can have at most {MAX_LINES} {what}.");
        return Err(ApiError::bad_request(message));
    }
    lines
        .iter()
        .map(|line| read(line).map_err(ApiError::bad_request))
        .collect()
}

impl Wanted {
    fn read(new: &NewContainer) -> Result<Self, ApiError> {
        let name = container_spec::container_name(new.name.trim());
        let name = name.map_err(ApiError::bad_request)?.to_owned();
        let image = ImageReference::parse(&new.image)
            .ok_or_else(|| ApiError::bad_request("Enter an image like nginx:1.29."))?;
        let ports = checked("ports", &new.ports, container_spec::port)?;
        let volumes = checked("volumes", &new.volumes, container_spec::volume)?;
        let variables = checked("variables", &new.environment, |line| {
            container_spec::variable(line).map(|(name, value)| (name.to_owned(), value.to_owned()))
        })?;
        let restart = match new.restart_policy.as_str() {
            "" => "no",
            asked => RESTART_POLICIES
                .into_iter()
                .find(|known| *known == asked)
                .ok_or_else(|| ApiError::bad_request("This restart policy does not exist."))?,
        };
        let network = match new.network.trim() {
            "" => "bridge",
            network => container_spec::container_name(network).map_err(ApiError::bad_request)?,
        };
        let command = container_spec::words(&new.command).map_err(ApiError::bad_request)?;

        let mut exposed = Map::new();
        let mut bindings: Map<String, Value> = Map::new();
        for port in &ports {
            let inside = format!("{}/{}", port.container, port.protocol);
            exposed.insert(inside.clone(), json!({}));
            let outside = json!({"HostIp": port.address, "HostPort": port.host.to_string()});
            let known = bindings.entry(inside).or_insert_with(|| json!([]));
            if let Some(known) = known.as_array_mut() {
                known.push(outside);
            }
        }
        let binds = volumes.iter().map(|volume| {
            let mode = if volume.read_only { ":ro" } else { "" };
            format!("{}:{}{mode}", volume.source, volume.target)
        });
        let binds: Vec<String> = binds.collect();
        let variables: Vec<String> = variables
            .iter()
            .map(|(name, value)| format!("{name}={value}"))
            .collect();
        let mut body = json!({
            "Image": image.to_string(),
            "Env": variables,
            "ExposedPorts": exposed,
            "HostConfig": {
                "PortBindings": bindings,
                "Binds": binds,
                "NetworkMode": network,
                "RestartPolicy": {"Name": restart, "MaximumRetryCount": 0},
            },
        });
        if !command.is_empty() {
            body["Cmd"] = json!(command);
        }
        let mut summary = image.to_string();
        for (what, lines) in [("ports", &new.ports), ("volumes", &binds)] {
            if !lines.is_empty() {
                summary.push_str(&format!(", {what} {}", lines.join(" ")));
            }
        }
        if network != "bridge" {
            summary.push_str(&format!(", network {network}"));
        }
        Ok(Self {
            name,
            image,
            body,
            summary,
        })
    }
}

/// Pulls an image and says how far it is.
pub(super) async fn pull(
    client: &DockerClient,
    host: &str,
    image: &ImageReference,
    auth: Option<&RegistryCredentials>,
    change: &Change,
) -> Result<(), ApiError> {
    change.step(format!("Pulling {image}"));
    let said = |progress: PullProgress| {
        let PullProgress {
            layers_done,
            layers,
        } = progress;
        change.step(format!("Pulling {image}, {layers_done} of {layers} layers"));
    };
    let pulled = client.pull_image_with_auth(image, auth, said).await;
    pulled.map_err(|err| refusal(host, &format!("pull {image}"), &err))
}

async fn create_and_start(
    client: &DockerClient,
    host: &str,
    wanted: &Wanted,
    auth: Option<&RegistryCredentials>,
    change: &Change,
) -> Result<(), ApiError> {
    let Wanted { name, image, .. } = wanted;
    let known = client.image(&image.to_string()).await;
    let known = known.map_err(|err| refusal(host, &format!("find {image}"), &err))?;
    if known.is_none() {
        pull(client, host, image, auth, change).await?;
    }
    change.step(format!("Starting {name}"));
    let id = client.create_container(name, &wanted.body).await;
    let id = id.map_err(|err| refusal(host, &format!("create {name}"), &err))?;
    let started = client.container_action(&id, ContainerAction::Start).await;
    let Err(err) = started else { return Ok(()) };
    let failed = refusal(host, &format!("start {name}"), &err);
    // Nobody asked for a container that cannot start, and it would keep the name.
    match client.remove_container(&id, true).await {
        Ok(()) | Err(ConnectorError::HttpStatus { status: 404, .. }) => Err(failed),
        Err(_) => Err(ApiError::new(
            failed.status(),
            format!("{} {name} was created and is stopped.", failed.message()),
        )),
    }
}

pub(in super::super) async fn create(
    State(state): State<ConnectorsApiState>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Body,
) -> Result<(StatusCode, Json<ContainerChange>), ApiError> {
    require_bearer(&state, &headers)?;
    let new: NewContainer = read_json_body(body, MAX_REQUEST_BYTES).await?;
    let wanted = Wanted::read(&new)?;
    let (host, client) = state.docker_host(&id)?;
    let auth = state.registry_auth_for_image(&wanted.image);
    let client = client.with_timeout(ACTION_TIMEOUT);
    let change = state.changes.begin((&id, &host), &wanted.name, "create")?;
    let running = change.record();
    let actor = access::actor();
    let audit = state.audit.clone();
    let work = async move {
        let result = create_and_start(&client, &host, &wanted, auth.as_ref(), &change).await;
        let target = format!("{} on {host}", wanted.name);
        let (outcome, detail, message) = match &result {
            Ok(()) => (
                "applied",
                wanted.summary.as_str(),
                format!("{target} runs."),
            ),
            Err(err) => ("failed", err.message(), err.message().to_owned()),
        };
        change.finish(result.is_ok(), &message);
        audit
            .record_for(&actor, "container.create", &target, outcome, detail)
            .await;
        result.map(|()| change.record())
    };
    Ok(match finish_or_continue(work).await? {
        Some(done) => (StatusCode::CREATED, Json(done?)),
        None => (StatusCode::ACCEPTED, Json(running)),
    })
}

#[cfg(test)]
mod tests {
    use axum::http::StatusCode;
    use labtether_client_core::containers::NewContainer;
    use serde_json::json;

    use super::Wanted;

    fn list(lines: &[&str]) -> Vec<String> {
        lines.iter().map(|&line| line.to_owned()).collect()
    }

    /// Risk: a container gets another port, folder or policy than the form says, or a password
    /// from its environment ends up in the audit log.
    #[test]
    fn docker_is_asked_for_what_the_form_says() {
        let new = NewContainer {
            name: "web".to_owned(),
            image: "nginx:1.29".to_owned(),
            ports: list(&["8080:80", "127.0.0.1:8443:443"]),
            volumes: list(&["/srv/web:/data:ro", "cache:/cache"]),
            environment: list(&["TOKEN=not-for-the-log"]),
            restart_policy: "unless-stopped".to_owned(),
            network: "front".to_owned(),
            command: "nginx -g 'daemon off;'".to_owned(),
        };
        let wanted = Wanted::read(&new).expect("a container");
        assert_eq!(
            wanted.body,
            json!({
                "Image": "nginx:1.29",
                "Env": ["TOKEN=not-for-the-log"],
                "Cmd": ["nginx", "-g", "daemon off;"],
                "ExposedPorts": {"80/tcp": {}, "443/tcp": {}},
                "HostConfig": {
                    "PortBindings": {
                        "80/tcp": [{"HostIp": "", "HostPort": "8080"}],
                        "443/tcp": [{"HostIp": "127.0.0.1", "HostPort": "8443"}]
                    },
                    "Binds": ["/srv/web:/data:ro", "cache:/cache"],
                    "NetworkMode": "front",
                    "RestartPolicy": {"Name": "unless-stopped", "MaximumRetryCount": 0}
                }
            })
        );
        assert!(!wanted.summary.contains("not-for-the-log"));
        assert!(wanted.summary.contains("/srv/web:/data:ro"));
        // Joining another container's network is not in the form, so it is refused.
        let odd = NewContainer {
            network: "container:hub".to_owned(),
            ..new
        };
        let refused = Wanted::read(&odd).expect_err("refused");
        assert_eq!(refused.status(), StatusCode::BAD_REQUEST);
    }
}
