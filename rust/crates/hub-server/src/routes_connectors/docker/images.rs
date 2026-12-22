//! Images of every Docker host: how large they are, what uses them, and their removal.

use std::collections::HashMap;

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use labtether_client_core::containers::{ImageList, ImageRecord};
use labtether_connector_docker::{ConnectorError, DockerClient, validate_image_id};
use tokio::task::JoinSet;

use super::super::containers::{ACTION_TIMEOUT, list_error};
use super::super::{ConnectorsApiState, require_bearer};
use super::{ApiError, refusal};

const NO_NAME: &str = "<none>";

/// Reads the images of one host with the containers that were made from each.
async fn images_of(
    id: &str,
    host: &str,
    client: &DockerClient,
) -> Result<Vec<ImageRecord>, ConnectorError> {
    let (images, containers) = tokio::join!(client.list_images(), client.list_containers(true));
    let mut used: HashMap<String, Vec<String>> = HashMap::new();
    for container in containers? {
        let name = container.names.first().cloned().unwrap_or_default();
        let users = used.entry(container.image_id).or_default();
        users.push(name.trim_start_matches('/').to_owned());
    }
    let images = images?.into_iter().map(|image| ImageRecord {
        used_by: used.remove(&image.id).unwrap_or_default(),
        id: image.id,
        connector_id: id.to_owned(),
        host_name: host.to_owned(),
        names: image
            .repo_tags
            .into_iter()
            .filter(|name| !name.contains(NO_NAME))
            .collect(),
        size_bytes: image.size,
        created_unix: image.created,
    });
    Ok(images.collect())
}

pub(super) async fn list(
    State(state): State<ConnectorsApiState>,
    headers: HeaderMap,
) -> Result<Json<ImageList>, ApiError> {
    require_bearer(&state, &headers)?;
    let mut asked = JoinSet::new();
    for (id, host, client) in state.docker_hosts()? {
        asked.spawn(async move {
            let found = images_of(&id, &host, &client).await;
            found.map_err(|err| match list_error(&host, &err) {
                text if text.ends_with("list its containers.") => {
                    format!("{host} could not list its images.")
                }
                text => text,
            })
        });
    }
    let mut out = ImageList::default();
    while let Some(answer) = asked.join_next().await {
        match answer {
            Ok(Ok(images)) => out.images.extend(images),
            Ok(Err(problem)) => out.problems.push(problem),
            Err(_) => {}
        }
    }
    // The largest first: this list is for making room.
    out.images.sort_by(|a, b| {
        let key = |image: &ImageRecord| (std::cmp::Reverse(image.size_bytes), image.id.clone());
        key(a).cmp(&key(b))
    });
    out.problems.sort();
    Ok(Json(out))
}

pub(super) async fn remove(
    State(state): State<ConnectorsApiState>,
    Path((id, image_id)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    require_bearer(&state, &headers)?;
    let (host, client) = state.docker_host(&id)?;
    validate_image_id(&image_id).map_err(|err| refusal(&host, "", &err))?;
    let client = client.with_timeout(ACTION_TIMEOUT);
    let images = images_of(&id, &host, &client).await;
    let images = images.map_err(|err| refusal(&host, "list its images", &err))?;
    let image = images.into_iter().find(|image| image.id == image_id);
    let image =
        image.ok_or_else(|| ApiError::not_found(format!("This image is not on {host}.")))?;
    let label = match image.names.first() {
        Some(name) => name.clone(),
        None => "an image without a name".to_owned(),
    };
    if !image.used_by.is_empty() {
        let users = crate::http_util::listed(&image.used_by);
        return Err(ApiError::conflict(format!("{label} is used by {users}.")));
    }
    // Docker refuses an ID with several names, so each name goes first. The image goes with
    // the last one.
    let names = if image.names.is_empty() {
        vec![image.id]
    } else {
        image.names
    };
    let mut result = Ok(());
    for name in &names {
        result = client.remove_image(name).await;
        if result.is_err() {
            break;
        }
    }
    let result = result.map_err(|err| refusal(&host, &format!("remove {label}"), &err));
    let outcome = if result.is_ok() { "applied" } else { "failed" };
    let detail = result.as_ref().err().map_or("", ApiError::message);
    let target = format!("{label} on {host}");
    state
        .audit
        .record("image.remove", &target, outcome, detail)
        .await;
    result.map(|()| StatusCode::NO_CONTENT)
}
