//! The routes for connections, for the storage behind them and for guests. What each one needs
//! is in [`crate::access`].

use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::routing::{get, patch, post};
use axum::{Json, Router};
use labtether_client_core::connections::{
    ConnectionDraft, ConnectionRecord, ConnectionTest, GuestAction, StorageVolume,
};

use super::Connections;
use crate::access;
use crate::edits::finish;
use crate::http_util::{self, ApiError, read_json_body, read_optional_json_body};

/// A certificate chain fits easily.
const MAX_REQUEST_BYTES: usize = 64 * 1024;

pub fn connections_router(state: Connections) -> Router {
    Router::new()
        .route("/api/v2/connections", get(list).post(add))
        .route("/api/v2/connections/test", post(test_new))
        .route("/api/v2/connections/{id}", patch(change).delete(remove))
        .route("/api/v2/connections/{id}/test", post(test_saved))
        .route("/api/v2/storage", get(storage))
        .route("/api/v2/guests/{asset_id}/{action}", post(control_guest))
        .with_state(state)
}

fn require_bearer(state: &Connections, headers: &HeaderMap) -> Result<(), ApiError> {
    http_util::require_bearer(state.api_tokens(), headers)
}

async fn list(
    State(state): State<Connections>,
    headers: HeaderMap,
) -> Result<Json<Vec<ConnectionRecord>>, ApiError> {
    require_bearer(&state, &headers)?;
    let demo = state.collector().inventory().demo_records();
    if !demo.is_empty() {
        return Ok(Json(demo));
    }
    Ok(Json(state.list()))
}

async fn add(
    State(state): State<Connections>,
    headers: HeaderMap,
    body: Body,
) -> Result<(StatusCode, Json<ConnectionRecord>), ApiError> {
    require_bearer(&state, &headers)?;
    let draft = read_json_body(body, MAX_REQUEST_BYTES).await?;
    let actor = access::actor();
    let added = finish(async move { state.add(&actor, draft).await }).await?;
    Ok((StatusCode::CREATED, Json(added)))
}

async fn test_new(
    State(state): State<Connections>,
    headers: HeaderMap,
    body: Body,
) -> Result<Json<ConnectionTest>, ApiError> {
    require_bearer(&state, &headers)?;
    let draft: ConnectionDraft = read_json_body(body, MAX_REQUEST_BYTES).await?;
    Ok(Json(state.test(None, draft).await?))
}

async fn test_saved(
    State(state): State<Connections>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Body,
) -> Result<Json<ConnectionTest>, ApiError> {
    require_bearer(&state, &headers)?;
    let draft: ConnectionDraft = read_optional_json_body(body, MAX_REQUEST_BYTES).await?;
    Ok(Json(state.test(Some(&id), draft).await?))
}

async fn change(
    State(state): State<Connections>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Body,
) -> Result<Json<ConnectionRecord>, ApiError> {
    require_bearer(&state, &headers)?;
    let draft = read_json_body(body, MAX_REQUEST_BYTES).await?;
    let actor = access::actor();
    let changed = finish(async move { state.change(&actor, &id, draft).await });
    Ok(Json(changed.await?))
}

async fn remove(
    State(state): State<Connections>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    require_bearer(&state, &headers)?;
    let actor = access::actor();
    finish(async move { state.remove(&actor, &id).await }).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn storage(
    State(state): State<Connections>,
    headers: HeaderMap,
) -> Result<Json<Vec<StorageVolume>>, ApiError> {
    require_bearer(&state, &headers)?;
    Ok(Json(state.collector().inventory().volumes()))
}

async fn control_guest(
    State(state): State<Connections>,
    Path((asset_id, action)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    require_bearer(&state, &headers)?;
    let action = GuestAction::parse(&action)
        .ok_or_else(|| ApiError::not_found("LabTether cannot do this with a guest."))?;
    let actor = access::actor();
    state.control_guest(actor, asset_id, action).await?;
    Ok(StatusCode::NO_CONTENT)
}
