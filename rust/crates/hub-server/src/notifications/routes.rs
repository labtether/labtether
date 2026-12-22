//! `/api/v2/notifications`: the channels, their history and the test message.

use std::sync::Arc;

use axum::body::Body;
use axum::extract::{Path, Request, State};
use axum::http::StatusCode;
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use labtether_client_core::notifications::{ChannelDraft, ChannelRecord, ChannelTest};
use labtether_hub_core::TokenRegistry;

use super::Notifications;
use crate::access;
use crate::http_util::{
    ApiError, finish_or_continue, no_store_json, read_json_body, read_optional_json_body,
    require_bearer,
};

/// A certificate is the largest part of a channel.
const LONGEST_REQUEST: usize = 128 * 1024;

pub(crate) fn router(state: Notifications, tokens: Arc<TokenRegistry>) -> Router {
    Router::new()
        .route("/api/v2/notifications", get(overview))
        .route("/api/v2/notifications/channels", post(add))
        .route("/api/v2/notifications/channels/test", post(test_draft))
        .route(
            "/api/v2/notifications/channels/{id}",
            put(change).delete(delete),
        )
        .route("/api/v2/notifications/channels/{id}/enable", post(enable))
        .route("/api/v2/notifications/channels/{id}/disable", post(disable))
        .route("/api/v2/notifications/channels/{id}/test", post(test_saved))
        .route_layer(middleware::from_fn_with_state(tokens, signed_in))
        .with_state(state)
}

/// The check in front of all routes lets a caller without a sign-in through to here.
async fn signed_in(
    State(tokens): State<Arc<TokenRegistry>>,
    request: Request,
    next: Next,
) -> Result<Response, ApiError> {
    require_bearer(&tokens, request.headers())?;
    Ok(next.run(request).await)
}

/// Runs a change to its end, so that the database and the running Hub agree even when the
/// client goes away in between.
pub(crate) async fn whole<T: Send + 'static>(
    work: impl Future<Output = Result<T, ApiError>> + Send + 'static,
) -> Result<T, ApiError> {
    finish_or_continue(work).await?.unwrap_or_else(|| {
        Err(ApiError::gateway_timeout(
            "This takes longer than 20 seconds. The Hub is still working on it.",
        ))
    })
}

async fn overview(State(state): State<Notifications>) -> Response {
    no_store_json(StatusCode::OK, state.overview())
}

async fn add(
    State(state): State<Notifications>,
    body: Body,
) -> Result<(StatusCode, Json<ChannelRecord>), ApiError> {
    let draft: ChannelDraft = read_json_body(body, LONGEST_REQUEST).await?;
    let by = access::actor();
    let added = whole(async move { state.add(draft, by).await }).await?;
    Ok((StatusCode::CREATED, Json(added)))
}

async fn change(
    State(state): State<Notifications>,
    Path(id): Path<String>,
    body: Body,
) -> Result<Json<ChannelRecord>, ApiError> {
    let draft: ChannelDraft = read_json_body(body, LONGEST_REQUEST).await?;
    let by = access::actor();
    whole(async move { state.change(&id, draft, &by).await })
        .await
        .map(Json)
}

async fn enable(
    State(state): State<Notifications>,
    Path(id): Path<String>,
) -> Result<Json<ChannelRecord>, ApiError> {
    turn(state, id, true).await
}

async fn disable(
    State(state): State<Notifications>,
    Path(id): Path<String>,
) -> Result<Json<ChannelRecord>, ApiError> {
    turn(state, id, false).await
}

async fn turn(state: Notifications, id: String, on: bool) -> Result<Json<ChannelRecord>, ApiError> {
    let by = access::actor();
    whole(async move { state.set_enabled(&id, on, &by).await })
        .await
        .map(Json)
}

async fn delete(
    State(state): State<Notifications>,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    let by = access::actor();
    whole(async move { state.delete(&id, &by).await }).await?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn test_draft(
    State(state): State<Notifications>,
    body: Body,
) -> Result<Json<ChannelTest>, ApiError> {
    let draft: ChannelDraft = read_json_body(body, LONGEST_REQUEST).await?;
    let by = access::actor();
    state.test(None, Some(draft), &by).await.map(Json)
}

async fn test_saved(
    State(state): State<Notifications>,
    Path(id): Path<String>,
    body: Body,
) -> Result<Json<ChannelTest>, ApiError> {
    let draft: Option<ChannelDraft> = read_optional_json_body(body, LONGEST_REQUEST).await?;
    let by = access::actor();
    state.test(Some(&id), draft, &by).await.map(Json)
}
