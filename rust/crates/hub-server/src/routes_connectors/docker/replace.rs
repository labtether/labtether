//! Puts a container on the newest version of its image: pull, make the same container again,
//! and swap the two. The old one stays until the new one runs, and comes back if it does not.

use std::time::Duration;

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use labtether_client_core::containers::ContainerChange;
use labtether_connector_docker::{
    ConnectorError, ContainerAction, ContainerDetails, DockerClient, Recreation,
    RegistryCredentials, plain_reason,
};
use labtether_hub_db::pg_container_swaps::PgPendingSwapRow;
use labtether_hub_db::unix_now;
use tokio::time::sleep;

use super::super::{ConnectorsApiState, require_bearer};
use super::changes::Change;
use super::create::pull;
use super::detail::{inspect, newer_image};
use super::{ApiError, refusal};
use crate::access;
use crate::http_util::{finish_or_continue, random_id};

/// A container can take minutes to stop when it was made so.
const STOP_TIMEOUT: Duration = Duration::from_secs(10 * 60);
const LOOK_EVERY: Duration = Duration::from_secs(1);
/// The new container has to stay up this long.
const STAYS_UP_FOR: u32 = 5;
/// How long its health check may take to pass. After that it counts as started.
const HEALTHY_WITHIN: u32 = 60;

enum Outcome {
    Updated,
    AlreadyNewest,
}

struct Swap<'a> {
    state: &'a ConnectorsApiState,
    connector_id: &'a str,
    client: &'a DockerClient,
    host: &'a str,
    old: &'a ContainerDetails,
    /// Name of the old container while the new one has its name.
    aside: String,
    was_running: bool,
    actor: &'a str,
}

impl Swap<'_> {
    async fn run(&self, again: &Recreation, change: &Change) -> Result<(), ApiError> {
        let Self {
            client, host, old, ..
        } = self;
        let name = &old.name;
        change.step(format!("Replacing {name}"));
        self.state
            .record_pending_swap(PgPendingSwapRow {
                id: self.aside.clone(),
                connector_id: self.connector_id.to_owned(),
                host_name: (*host).to_owned(),
                container_name: name.clone(),
                old_id: old.id.clone(),
                new_id: None,
                aside_name: self.aside.clone(),
                was_running: self.was_running,
                actor: self.actor.to_owned(),
                started_unix: unix_now(),
            })
            .await;
        // Made under another name first, so a refusal costs no downtime.
        let new_name = format!("{}-new", self.aside);
        let new_id = match client.create_again(&new_name, again).await {
            Ok(id) => id,
            Err(err) => {
                self.state.clear_pending_swap(&self.aside).await;
                return Err(refusal(host, &format!("create the new {name}"), &err));
            }
        };
        self.state
            .set_pending_swap_new_id(&self.aside, &new_id)
            .await;
        let result = async {
            self.stop_old().await?;
            self.rename(&old.id, &self.aside).await?;
            self.rename(&new_id, name).await?;
            if self.was_running {
                self.start_new(&new_id, change).await?;
            }
            Ok::<(), String>(())
        };
        if let Err(problem) = result.await {
            let (err, restored) = self.go_back(&new_id, problem).await;
            if restored {
                self.state.clear_pending_swap(&self.aside).await;
            }
            return Err(err);
        }
        let removed = client.remove_container(&old.id, true).await;
        match removed {
            Ok(()) | Err(ConnectorError::HttpStatus { status: 404, .. }) => {
                self.state.clear_pending_swap(&self.aside).await;
                Ok(())
            }
            Err(err) => {
                let reason = refusal(host, &format!("remove the old {name}"), &err);
                let reason = reason.message();
                let aside = &self.aside;
                Err(ApiError::bad_gateway(format!(
                    "{name} runs on the new image. {reason} It is stopped and called {aside}."
                )))
            }
        }
    }

    async fn stop_old(&self) -> Result<(), String> {
        if !self.was_running {
            return Ok(());
        }
        let stopped = self
            .client
            .container_action(&self.old.id, ContainerAction::Stop);
        match stopped.await {
            Ok(()) | Err(ConnectorError::HttpStatus { status: 304, .. }) => Ok(()),
            Err(err) => Err(self.refused(&format!("stop {}", self.old.name), &err)),
        }
    }

    async fn rename(&self, id: &str, name: &str) -> Result<(), String> {
        let renamed = self.client.rename_container(id, name).await;
        renamed.map_err(|err| self.refused(&format!("rename {}", self.old.name), &err))
    }

    async fn start_new(&self, id: &str, change: &Change) -> Result<(), String> {
        let name = &self.old.name;
        change.step(format!("Starting {name}"));
        let started = self.client.container_action(id, ContainerAction::Start);
        started
            .await
            .map_err(|err| self.refused(&format!("start the new {name}"), &err))?;
        for second in 1..=HEALTHY_WITHIN {
            sleep(LOOK_EVERY).await;
            let now = self.client.container(id).await;
            let now = now.map_err(|err| self.refused(&format!("read the new {name}"), &err))?;
            let state = &now.state;
            if !state.running || state.restarting || now.restart_count > 0 {
                let why = plain_reason(&state.error);
                return Err(if why.is_empty() {
                    format!("The new {name} stopped with exit code {}.", state.exit_code)
                } else {
                    format!("The new {name} stopped: {why}.")
                });
            }
            match now.health.as_str() {
                "unhealthy" => return Err(format!("The health check of the new {name} failed.")),
                "starting" => change.step(format!("Waiting for the health check of {name}")),
                _ if second >= STAYS_UP_FOR => break,
                _ => {}
            }
        }
        Ok(())
    }

    /// Removes the new container and gives the old one its name and its state back.
    /// Returns `(error, restored_cleanly)`.
    async fn go_back(&self, new_id: &str, problem: String) -> (ApiError, bool) {
        let name = &self.old.name;
        let removed = self.client.remove_container(new_id, true).await;
        let back = async {
            if let Err(err) = removed {
                return Err(self.refused(&format!("remove the new {name}"), &err));
            }
            let now = self.client.container(&self.old.id).await;
            if now.is_ok_and(|now| now.name != *name) {
                self.rename(&self.old.id, name).await?;
            }
            if !self.was_running {
                return Ok(());
            }
            let started = self
                .client
                .container_action(&self.old.id, ContainerAction::Start);
            match started.await {
                Ok(()) | Err(ConnectorError::HttpStatus { status: 304, .. }) => Ok(()),
                Err(err) => Err(self.refused(&format!("start the old {name}"), &err)),
            }
        };
        match back.await {
            Ok(()) if self.was_running => (
                ApiError::bad_gateway(format!("{problem} {name} runs on the old image again.")),
                true,
            ),
            Ok(()) => (
                ApiError::bad_gateway(format!("{problem} {name} is still on the old image.")),
                true,
            ),
            Err(second) => (
                ApiError::bad_gateway(format!("{problem} {second} The old {name} is stopped.")),
                false,
            ),
        }
    }

    fn refused(&self, what: &str, err: &ConnectorError) -> String {
        refusal(self.host, what, err).message().to_owned()
    }
}

async fn replace(
    state: &ConnectorsApiState,
    (connector_id, host): (&str, &str),
    client: &DockerClient,
    old: &ContainerDetails,
    auth: Option<&RegistryCredentials>,
    change: &Change,
    actor: &str,
) -> Result<Outcome, ApiError> {
    let image = newer_image(old).map_err(ApiError::conflict)?;
    let find = |err: ConnectorError| refusal(host, &format!("find {image}"), &err);
    // Docker drops the image of a running container when a build takes over its name. Then
    // nothing tells which settings the image made, and they would stay as they were for good.
    let before = client.image(&old.image_id).await.map_err(find)?;
    let before = before.ok_or_else(|| {
        let name = &old.name;
        ApiError::conflict(format!(
            "{host} no longer has the image that {name} was made from. Without it, the settings \
             of {name} cannot be carried over. Remove it and run it again."
        ))
    })?;
    pull(client, host, &image, auth, change).await?;
    let newest = client.image(&image.to_string()).await.map_err(find)?;
    let newest = newest.ok_or_else(|| {
        ApiError::bad_gateway(format!("{host} pulled {image} but does not have it."))
    })?;
    if newest.id == old.image_id {
        return Ok(Outcome::AlreadyNewest);
    }
    let state_of = &old.state;
    let swap = Swap {
        state,
        connector_id,
        client,
        host,
        old,
        aside: random_id(&format!("{}-old", old.name)),
        was_running: state_of.running || state_of.restarting || state_of.paused,
        actor,
    };
    let again = old.on_new_image(&old.image, &before.config);
    let target = format!("{} on {host}", old.name);
    state
        .audit
        .record_for(
            actor,
            "container.update.started",
            &target,
            "started",
            &old.image,
        )
        .await;
    swap.run(&again, change).await?;
    Ok(Outcome::Updated)
}

pub(super) async fn update(
    State(state): State<ConnectorsApiState>,
    Path((id, container_id)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<(StatusCode, Json<ContainerChange>), ApiError> {
    require_bearer(&state, &headers)?;
    state.recover_pending_swaps().await;
    let (host, client) = state.docker_host(&id)?;
    let old = inspect(&client, &host, &container_id).await?;
    let image = newer_image(&old).map_err(ApiError::conflict)?;
    let auth = state.registry_auth_for_image(&image);
    let client = client.with_timeout(STOP_TIMEOUT);
    let change = state.changes.begin((&id, &host), &old.name, "update")?;
    let running = change.record();
    let actor = access::actor();
    let audit = state.audit.clone();
    let swap_state = state.clone();
    let connector_id = id.clone();
    let work = async move {
        let (name, image) = (&old.name, &old.image);
        let result = replace(
            &swap_state,
            (&connector_id, &host),
            &client,
            &old,
            auth.as_ref(),
            &change,
            &actor,
        )
        .await;
        let target = format!("{name} on {host}");
        let (outcome, detail, message) = match &result {
            Ok(Outcome::Updated) => (
                "applied",
                image.clone(),
                format!("{target} runs the newest {image}."),
            ),
            Ok(Outcome::AlreadyNewest) => (
                "applied",
                format!("{image} was already the newest"),
                format!("{target} already has the newest {image}."),
            ),
            Err(err) => ("failed", err.message().to_owned(), err.message().to_owned()),
        };
        change.finish(result.is_ok(), &message);
        audit
            .record_for(&actor, "container.update", &target, outcome, &detail)
            .await;
        result.map(|_| change.record())
    };
    Ok(match finish_or_continue(work).await? {
        Some(done) => (StatusCode::OK, Json(done?)),
        None => (StatusCode::ACCEPTED, Json(running)),
    })
}
