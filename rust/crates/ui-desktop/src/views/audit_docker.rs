//! What the audit log says about containers, images and Compose stacks.

use super::audit_words::{Words, say};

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
