//! What the audit log says about containers, images and Compose stacks.

use labtether_ui_state::DesktopState;

use super::audit_words::{Words, say};

/// Docker's short form of a container ID.
const SHORT_ID: usize = 12;

pub(super) fn words(event: &str) -> Option<Words> {
    Some(match event {
        "container.create" => say("created {}", "create {}", "a container"),
        "container.update" => say("updated {}", "update {}", "a container"),
        "container.update.started" => {
            say("started updating {}", "start updating {}", "a container")
        }
        "container.update.recovered" => say(
            "recovered an interrupted update of {}",
            "recover {}",
            "a container",
        ),
        "container.remove" => say("removed {}", "remove {}", "a container"),
        "container.environment" => say(
            "read the environment of {}",
            "read the environment of {}",
            "a container",
        ),
        "image.remove" => say("removed the image {}", "remove the image {}", ""),
        "stack.create" => say("deployed the stack {}", "deploy the stack {}", ""),
        "stack.change" => say("changed the stack {}", "change the stack {}", ""),
        "stack.start" => say("started the stack {}", "start the stack {}", ""),
        "stack.stop" => say("stopped the stack {}", "stop the stack {}", ""),
        "stack.update" => say("updated the stack {}", "update the stack {}", ""),
        "stack.remove" => say("removed the stack {}", "remove the stack {}", ""),
        "docker.registry.added" => say(
            "added the Docker registry {}",
            "add the Docker registry {}",
            "a Docker registry",
        ),
        "docker.registry.updated" => say(
            "updated the Docker registry {}",
            "update the Docker registry {}",
            "a Docker registry",
        ),
        "docker.registry.removed" => say(
            "removed the Docker registry {}",
            "remove the Docker registry {}",
            "a Docker registry",
        ),
        _ => return None,
    })
}

/// "nginx on docker01". The Hub may write the ID of the container instead of its name.
pub(super) fn container(state: &DesktopState, target: &str) -> String {
    let Some((id, host)) = target.split_once(" on ") else {
        return target.to_owned();
    };
    let looks_like_an_id = id.len() >= SHORT_ID && id.bytes().all(|byte| byte.is_ascii_hexdigit());
    if !looks_like_an_id {
        return target.to_owned();
    }
    let mut containers = state.infra.containers.iter();
    let known = containers.find(|it| it.id.starts_with(id) || id.starts_with(&*it.id));
    let name = known.map_or("a container", |container| &*container.name);
    format!("{name} on {host}")
}
