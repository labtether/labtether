//! One container of a Docker host: what it is, its output, and making, updating and removing
//! it. The Hub asks the Docker API of the host. Compose is not part of that API, so stacks go
//! through the agent of a device instead: see `routes_stacks`.

mod changes;
mod create;
mod detail;
mod images;
mod logs;
mod recovery;
mod replace;

use axum::Router;
use axum::routing::{delete, get, post};

use super::ConnectorsApiState;
use super::containers::refusal;
use super::errors::ApiError;

pub(super) use changes::ContainerChanges;
pub(super) use create::create;
pub(super) use recovery::PendingSwaps;

pub(super) fn routes() -> Router<ConnectorsApiState> {
    const CONTAINER: &str = "/api/v2/connectors/docker/{id}/containers/{container_id}";
    let under = |path: &str| format!("{CONTAINER}/{path}");
    Router::new()
        .route(CONTAINER, get(detail::read).delete(detail::remove))
        .route(&under("usage"), get(detail::usage))
        .route(&under("environment"), get(detail::environment))
        .route(&under("logs"), get(logs::open))
        .route(&under("update"), post(replace::update))
        .route(
            "/api/v2/connectors/docker/{id}/networks",
            get(detail::networks),
        )
        .route(
            "/api/v2/connectors/docker/{id}/images/{image_id}",
            delete(images::remove),
        )
        .route("/api/v2/containers/images", get(images::list))
        .route("/api/v2/containers/changes", get(changes::list))
}

/// Whether the Hub itself runs in this container. Stopping it would stop the work halfway.
fn runs_the_hub(container_id: &str) -> bool {
    let mounts = std::fs::read_to_string("/proc/self/mountinfo").unwrap_or_default();
    own_container(&mounts).is_some_and(|own| own.starts_with(container_id))
}

/// Docker mounts `…/containers/<id>/hostname` into every container.
fn own_container(mounts: &str) -> Option<&str> {
    mounts.lines().find_map(|line| {
        let (_, rest) = line.split_once("/containers/")?;
        let (id, file) = rest.split_once('/')?;
        let is_id = id.len() == 64 && id.bytes().all(|byte| byte.is_ascii_hexdigit());
        (is_id && file.starts_with("hostname")).then_some(id)
    })
}

#[cfg(test)]
mod tests {
    use super::own_container;

    /// Risk: a person updates the container that the Hub runs in, and the Hub stops itself
    /// before the new one is started.
    #[test]
    fn the_hub_knows_the_container_it_runs_in() {
        let id = "0a".repeat(32);
        let mounts = format!(
            "701 699 0:47 / /proc rw - proc proc rw\n\
             712 690 8:1 /var/lib/docker/containers/{id}/resolv.conf /etc/resolv.conf rw - ext4 a rw\n\
             713 690 8:1 /var/lib/docker/containers/{id}/hostname /etc/hostname rw - ext4 a rw\n"
        );
        assert_eq!(own_container(&mounts), Some(id.as_str()));
        assert_eq!(own_container("22 1 8:1 / / rw - ext4 /dev/sda1 rw"), None);
    }
}
