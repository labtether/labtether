//! The routes for people under `/api/v2/updates/agent`, and the ones from which the devices get
//! the release.

use std::path::PathBuf;
use std::time::Duration;

use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, HeaderValue, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use futures_util::stream;
use hyper::body::Bytes;
use labtether_client_core::agent_updates::AgentUpdates;
use serde::Deserialize;
use tokio::io::AsyncReadExt;
use tokio::sync::{OwnedSemaphorePermit, mpsc};
use tokio::time::{Instant, timeout, timeout_at};

use super::AgentUpdateState;
use super::run::Starter;
use crate::access;
use crate::http_util::{
    ApiError, extract_bearer, finish_or_continue, read_json_body, require_bearer,
};
use crate::sign_in_limit::Client;

const MAX_BODY: usize = 256 * 1024;
const CHUNK: usize = 64 * 1024;
/// The device waits a minute for an answer.
const FIND_WITHIN: Duration = Duration::from_secs(50);
/// A device that takes nothing for this long is gone.
const STALL: Duration = Duration::from_secs(60);
/// A device that reads slowly must not keep others out for ever.
const SEND_WITHIN: Duration = Duration::from_secs(20 * 60);

/// Returns the routes about agent versions and updates.
pub fn agent_updates_router(state: AgentUpdateState) -> Router {
    let people = "/api/v2/updates/agent";
    let devices = "/api/v2/agents/update";
    Router::new()
        .route(people, get(overview).post(update))
        .route(&format!("{people}/check"), post(check))
        .route(&format!("{people}/stop"), post(stop))
        .route(&format!("{devices}/manifest"), get(manifest))
        .route(&format!("{devices}/signature"), get(signature))
        .route(&format!("{devices}/files/{{name}}"), get(program))
        .with_state(state)
}

type Overview = Result<Json<AgentUpdates>, ApiError>;

async fn overview(State(state): State<AgentUpdateState>, headers: HeaderMap) -> Overview {
    require_bearer(&state.parts().api_tokens, &headers)?;
    state.overview().await.map(Json)
}

async fn check(State(state): State<AgentUpdateState>, headers: HeaderMap) -> Overview {
    require_bearer(&state.parts().api_tokens, &headers)?;
    let releases = state.releases().clone();
    // The result is in the overview, also when it is an error.
    let _ = finish_or_continue(async move { releases.check().await.is_ok() }).await?;
    state.overview().await.map(Json)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UpdateRequest {
    asset_ids: Vec<String>,
}

async fn update(State(state): State<AgentUpdateState>, headers: HeaderMap, body: Body) -> Overview {
    require_bearer(&state.parts().api_tokens, &headers)?;
    let request: UpdateRequest = read_json_body(body, MAX_BODY).await?;
    let starter = Starter::Person(access::actor());
    state.start(&request.asset_ids, starter).await?;
    state.overview().await.map(Json)
}

async fn stop(State(state): State<AgentUpdateState>, headers: HeaderMap) -> Overview {
    require_bearer(&state.parts().api_tokens, &headers)?;
    state.stop(&access::actor()).await?;
    state.overview().await.map(Json)
}

/// Devices show the secret with which they also connect.
async fn is_device(
    state: &AgentUpdateState,
    client: Client,
    headers: &HeaderMap,
) -> Result<(), ApiError> {
    let secret = extract_bearer(headers).ok_or_else(ApiError::unauthorized)?;
    state.parts().access.check(secret, client).await
}

async fn manifest(
    State(state): State<AgentUpdateState>,
    client: Client,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    is_device(&state, client, &headers).await?;
    let release = state.releases().ready().ok_or_else(|| no_release(&state))?;
    Ok(release.manifest_bytes.clone().into_response())
}

async fn signature(
    State(state): State<AgentUpdateState>,
    client: Client,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    is_device(&state, client, &headers).await?;
    let release = state.releases().ready().ok_or_else(|| no_release(&state))?;
    Ok(release.signature_bytes.clone().into_response())
}

fn no_release(state: &AgentUpdateState) -> ApiError {
    let known = state.releases().describe().problem;
    let problem = known.unwrap_or_else(|| "It has not found one yet.".to_owned());
    ApiError::unavailable(format!("The Hub has no agent release. {problem}"))
}

async fn program(
    State(state): State<AgentUpdateState>,
    Path(name): Path<String>,
    client: Client,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    is_device(&state, client, &headers).await?;
    let busy = |_| ApiError::unavailable("The Hub is busy with other updates. Try again.");
    let deadline = Instant::now() + FIND_WITHIN;
    let slot = timeout_at(deadline, state.0.downloads.clone().acquire_owned()).await;
    let slot = slot.map_err(busy)?;
    let slot = slot.map_err(|_| ApiError::unavailable("The Hub is stopping."))?;
    let releases = state.releases().clone();
    // Goes on when the device gives up, so that its next try finds the program.
    let found = tokio::spawn(async move { releases.program_named(&name).await });
    let found = timeout_at(deadline, found).await.map_err(|_| {
        ApiError::unavailable("The Hub is still getting this release. Try again in a minute.")
    })?;
    let found = found.map_err(|_| ApiError::internal("The Hub could not finish this."))?;
    let found = found.map_err(ApiError::unavailable)?;
    let (path, size) =
        found.ok_or_else(|| ApiError::not_found("The release has no program with this name."))?;
    let file = tokio::fs::File::open(&path).await;
    let file = file.map_err(|_| cannot_read(&path))?;
    let mut answer = Response::new(send(file, slot));
    let headers = answer.headers_mut();
    headers.insert(header::CONTENT_LENGTH, HeaderValue::from(size));
    let kind = HeaderValue::from_static("application/octet-stream");
    headers.insert(header::CONTENT_TYPE, kind);
    Ok(answer)
}

fn cannot_read(path: &std::path::Path) -> ApiError {
    let folder: PathBuf = path.parent().map(PathBuf::from).unwrap_or_default();
    ApiError::internal(format!("The Hub cannot read {}.", folder.display()))
}

/// Reads the file part by part in a task of its own, which ends when the device stops reading.
/// `slot` is free again then.
fn send(mut file: tokio::fs::File, slot: OwnedSemaphorePermit) -> Body {
    let (parts, waiting) = mpsc::channel(2);
    tokio::spawn(async move {
        let _slot = slot;
        let work = async {
            loop {
                let mut part = vec![0; CHUNK];
                let read = file.read(&mut part).await;
                let ended = !matches!(read, Ok(1..));
                let part = match read {
                    Ok(0) => return,
                    Ok(read) => {
                        part.truncate(read);
                        Ok(Bytes::from(part))
                    }
                    Err(err) => Err(err),
                };
                let sent = timeout(STALL, parts.send(part)).await;
                if ended || !matches!(sent, Ok(Ok(()))) {
                    return;
                }
            }
        };
        let _ = timeout(SEND_WITHIN, work).await;
    });
    Body::from_stream(stream::unfold(waiting, |mut waiting| async move {
        waiting.recv().await.map(|part| (part, waiting))
    }))
}
