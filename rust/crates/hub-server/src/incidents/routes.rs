//! `/api/v2/incidents`. The check in front of all routes asks for `incidents:read` or
//! `incidents:write`.

use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::routing::{get, post};
use axum::{Json, Router};
use labtether_client_core::incidents::{
    IncidentDetails, IncidentEdit, IncidentList, IncidentNote, NewIncident,
};
use labtether_hub_core::incidents::Incident;
use serde::Deserialize;

use super::Incidents;
use super::timeline::record;
use crate::access;
use crate::http_util::{ApiError, read_json_body, require_bearer};

const MAX_BODY: usize = 128 * 1024;

pub(crate) fn router(incidents: Incidents) -> Router {
    Router::new()
        .route("/api/v2/incidents", get(list).post(create))
        .route("/api/v2/incidents/{id}", get(read).patch(change))
        .route("/api/v2/incidents/{id}/notes", post(note))
        .with_state(incidents)
}

#[derive(Debug, Default, Deserialize)]
struct Which {
    /// `active` or `resolved`. All of them without it.
    status: Option<String>,
}

async fn list(
    State(incidents): State<Incidents>,
    Query(which): Query<Which>,
    headers: HeaderMap,
) -> Result<Json<IncidentList>, ApiError> {
    require_bearer(&incidents.inner.tokens, &headers)?;
    let resolved = match which.status.as_deref() {
        None | Some("" | "all") => None,
        Some("active") => Some(false),
        Some("resolved") => Some(true),
        Some(_) => {
            return Err(ApiError::bad_request(
                "The list can show active, resolved or all incidents.",
            ));
        }
    };
    let shows = |incident: &&std::sync::Arc<Incident>| {
        resolved.is_none_or(|resolved| incident.is_resolved() == resolved)
    };
    let all = incidents.list();
    let records = all.iter().filter(shows).map(|incident| record(incident));
    Ok(Json(IncidentList {
        incidents: records.collect(),
    }))
}

async fn read(
    State(incidents): State<Incidents>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<IncidentDetails>, ApiError> {
    require_bearer(&incidents.inner.tokens, &headers)?;
    let incident = incidents.find(&id)?;
    answer(&incidents, &incident).await
}

async fn create(
    State(incidents): State<Incidents>,
    headers: HeaderMap,
    body: Body,
) -> Result<(StatusCode, Json<IncidentDetails>), ApiError> {
    require_bearer(&incidents.inner.tokens, &headers)?;
    let new: NewIncident = read_json_body(body, MAX_BODY).await?;
    let incident = incidents.open_by_hand(new, &access::actor()).await?;
    Ok((StatusCode::CREATED, answer(&incidents, &incident).await?))
}

async fn change(
    State(incidents): State<Incidents>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Body,
) -> Result<Json<IncidentDetails>, ApiError> {
    require_bearer(&incidents.inner.tokens, &headers)?;
    let edit: IncidentEdit = read_json_body(body, MAX_BODY).await?;
    let incident = incidents.edit(&id, edit, &access::actor()).await?;
    answer(&incidents, &incident).await
}

async fn note(
    State(incidents): State<Incidents>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Body,
) -> Result<Json<IncidentDetails>, ApiError> {
    require_bearer(&incidents.inner.tokens, &headers)?;
    let note: IncidentNote = read_json_body(body, MAX_BODY).await?;
    let incident = incidents
        .add_note(&id, &note.text, &access::actor())
        .await?;
    answer(&incidents, &incident).await
}

async fn answer(
    incidents: &Incidents,
    incident: &Incident,
) -> Result<Json<IncidentDetails>, ApiError> {
    let with_audit = access::require("audit:read").is_ok();
    Ok(Json(incidents.details(incident, with_audit).await?))
}
