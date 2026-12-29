//! Admin HTTP routes for Tailscale LocalAPI status and Serve/Funnel control.

use axum::body::Body;
use axum::extract::State;
use axum::http::HeaderMap;
use axum::routing::get;
use axum::{Json, Router};
use labtether_client_core::tailscale::{TailscaleServeUpdate, TailscaleStatus};

use super::TailscaleManager;
use crate::access;
use crate::edits::finish;
use crate::http_util::{self, ApiError, read_json_body};

const MAX_REQUEST_BYTES: usize = 4 * 1024;

pub fn tailscale_router(state: TailscaleManager) -> Router {
    Router::new()
        .route("/api/v2/settings/tailscale", get(status).put(update))
        .with_state(state)
}

fn require_bearer(state: &TailscaleManager, headers: &HeaderMap) -> Result<(), ApiError> {
    http_util::require_bearer(state.api_tokens(), headers)
}

async fn status(
    State(state): State<TailscaleManager>,
    headers: HeaderMap,
) -> Result<Json<TailscaleStatus>, ApiError> {
    require_bearer(&state, &headers)?;
    Ok(Json(state.status().await))
}

async fn update(
    State(state): State<TailscaleManager>,
    headers: HeaderMap,
    body: Body,
) -> Result<Json<TailscaleStatus>, ApiError> {
    require_bearer(&state, &headers)?;
    let req: TailscaleServeUpdate = read_json_body(body, MAX_REQUEST_BYTES).await?;
    let actor = access::actor();
    let updated = finish(async move { state.apply_serve(&actor, req).await }).await?;
    Ok(Json(updated))
}
