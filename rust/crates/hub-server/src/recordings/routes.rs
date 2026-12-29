//! `/api/v2/recordings`. The check in front of all routes asks for `recordings:read` or
//! `recordings:write`, which only admins have.

use std::sync::PoisonError;

use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get};
use axum::{Json, Router};
use jiff::Timestamp;
use labtether_client_core::recordings::{RecordingList, RecordingRecord, recording_answer_head};
use labtether_hub_db::pg_recordings::PgRecording;
use labtether_hub_db::unix_now;

use super::{Recordings, failed, place};
use crate::access;
use crate::data_key::DataKey;
use crate::http_util::{ApiError, require_bearer};
use crate::routes_v2_compat::validation::query_param;

const MAX_LISTED: i64 = 500;
/// How much one answer holds. The app reads up to 4 MiB.
const ANSWER_BYTES: usize = 1024 * 1024;
/// Going on with a recording within this time is not watching it once more.
const SAME_WATCH: i64 = 30 * 60;

pub(crate) fn router(recordings: Recordings) -> Router {
    Router::new()
        .route("/api/v2/recordings", get(list))
        .route("/api/v2/recordings/{id}", delete(remove))
        .route("/api/v2/recordings/{id}/events", get(events))
        .with_state(recordings)
}

async fn list(
    State(recordings): State<Recordings>,
    headers: HeaderMap,
) -> Result<Json<RecordingList>, ApiError> {
    require_bearer(&recordings.inner.tokens, &headers)?;
    let mut answer = RecordingList {
        settings: recordings.settings(),
        ..RecordingList::default()
    };
    if let Some(pg) = &recordings.inner.pg {
        let rows = pg.list(MAX_LISTED).await.map_err(|err| failed(&err))?;
        answer.recordings = rows.into_iter().map(record).collect();
        let used = pg.total_bytes().await.map_err(|err| failed(&err))?;
        answer.used_bytes = used.unsigned_abs();
    } else {
        let demo = recordings.demo_records();
        if !demo.is_empty() {
            answer.used_bytes = demo.iter().map(|r| r.bytes).sum();
            answer.recordings = demo;
        }
    }
    Ok(Json(answer))
}

fn record(row: PgRecording) -> RecordingRecord {
    RecordingRecord {
        id: row.id,
        kind: row.kind,
        asset_id: row.asset_id,
        asset_name: row.asset_name,
        actor: row.actor,
        started_unix: row.started_unix,
        duration_ms: row.duration_ms.unsigned_abs(),
        bytes: row.bytes.unsigned_abs(),
        end: row.end_reason,
    }
}

/// Answers with the number of the next part and then with the events of one or more parts.
async fn events(
    State(recordings): State<Recordings>,
    Path(id): Path<String>,
    uri: Uri,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    require_bearer(&recordings.inner.tokens, &headers)?;
    let from = query_param(uri.query().unwrap_or_default(), "from")?;
    let from = from.map_or(Ok(0), |from| from.parse::<i32>());
    let from = from.ok().filter(|from| *from >= 0);
    let mut part = from.ok_or_else(|| ApiError::bad_request("from is the number of a part."))?;
    let recording = recordings.find(&id).await?;
    let DataKey::Ready(key) = recordings.inner.key.get() else {
        return Err(other_key());
    };
    recordings.note_watching(&recording).await;
    let mut answer = recording_answer_head(None).to_vec();
    while part < recording.parts && answer.len() < ANSWER_BYTES {
        let sealed = recordings.pg()?.part(&id, part).await;
        // Somebody deleted the recording in the meantime.
        let sealed = sealed.map_err(|err| failed(&err))?.ok_or_else(gone)?;
        let place = place(&id, part).ok_or_else(other_key)?;
        let open = key.open(place.as_bytes(), &sealed);
        answer.extend(open.map_err(|_| other_key())?);
        part += 1;
    }
    if part < recording.parts {
        let next = recording_answer_head(Some(part.unsigned_abs()));
        answer[..next.len()].copy_from_slice(&next);
    }
    let headers = [
        (header::CONTENT_TYPE, "application/octet-stream"),
        (header::CACHE_CONTROL, "no-store"),
    ];
    Ok((headers, answer).into_response())
}

async fn remove(
    State(recordings): State<Recordings>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    require_bearer(&recordings.inner.tokens, &headers)?;
    let recording = recordings.find(&id).await?;
    if recording.end_reason.is_empty() {
        return Err(ApiError::conflict(
            "This session is still being recorded. End it first.",
        ));
    }
    let deleted = recordings.pg()?.delete(&id).await;
    if !deleted.map_err(|err| failed(&err))? {
        return Err(gone());
    }
    recordings.note("recording.delete", &recording).await;
    Ok(StatusCode::NO_CONTENT)
}

impl Recordings {
    async fn find(&self, id: &str) -> Result<PgRecording, ApiError> {
        let found = self.pg()?.get(id).await;
        found.map_err(|err| failed(&err))?.ok_or_else(gone)
    }

    /// Writes down who watches what, whichever part they ask for first.
    async fn note_watching(&self, recording: &PgRecording) {
        let now = unix_now();
        let is_new = {
            let watched = self.inner.watched.lock();
            let mut watched = watched.unwrap_or_else(PoisonError::into_inner);
            watched.retain(|_, last| now - *last < SAME_WATCH);
            let who = (access::actor(), recording.id.clone());
            watched.insert(who, now).is_none()
        };
        if is_new {
            self.note("recording.watch", recording).await;
        }
    }

    async fn note(&self, action: &str, recording: &PgRecording) {
        let kind = match recording.kind.as_str() {
            "terminal" => "terminal",
            _ => "screen",
        };
        let started = Timestamp::from_second(recording.started_unix).unwrap_or_default();
        let started = started.strftime("%Y-%m-%d %H:%M UTC");
        let detail = format!("{kind} of {}, {started}", recording.actor);
        let audit = &self.inner.audit;
        audit
            .record(action, &recording.asset_id, "succeeded", &detail)
            .await;
    }
}

fn gone() -> ApiError {
    ApiError::not_found("This recording does not exist any more.")
}

fn other_key() -> ApiError {
    ApiError::conflict("This recording was encrypted with another key, so the Hub cannot open it.")
}
