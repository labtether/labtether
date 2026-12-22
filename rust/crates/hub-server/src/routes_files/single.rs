//! Requests that are done with one answer.

use std::time::Duration;

use axum::Json;
use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use data_encoding::BASE64;
use labtether_protocol::{FileAnswer, FileList, FileRequest, MAX_FILE_PART_BYTES};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use super::FilesApiState;
use super::ask::{Device, checked, checked_folder, unexpected};
use crate::access;
use crate::http_util::{ApiError, no_store_json, read_json_body};

/// Two of the longest paths, written with escapes.
pub(super) const MAX_BODY_BYTES: usize = 64 * 1024;
const QUICK: Duration = Duration::from_secs(30);
/// A little more than the agent gives a copy.
const LONG: Duration = Duration::from_secs(310);

#[derive(Debug, Deserialize)]
struct Folder {
    #[serde(default)]
    path: String,
    #[serde(default)]
    show_hidden: bool,
}

#[derive(Debug, Deserialize)]
struct Search {
    #[serde(default)]
    path: String,
    text: String,
    #[serde(default)]
    show_hidden: bool,
}

#[derive(Debug, Deserialize)]
pub(super) struct OnePath {
    pub(super) path: String,
}

#[derive(Debug, Deserialize)]
struct FromTo {
    from: String,
    to: String,
}

/// The start of a text file.
#[derive(Debug, Serialize)]
struct Preview {
    path: String,
    size: u64,
    modified: i64,
    text: String,
    /// The file is longer than `text`.
    truncated: bool,
}

async fn asked<T: DeserializeOwned>(
    state: &FilesApiState,
    asset_id: &str,
    headers: &HeaderMap,
    body: Body,
) -> Result<(Device, T), ApiError> {
    state.check(headers)?;
    let request = read_json_body(body, MAX_BODY_BYTES).await?;
    Ok((state.device(asset_id).await?, request))
}

pub(super) async fn list(
    State(state): State<FilesApiState>,
    Path(asset_id): Path<String>,
    headers: HeaderMap,
    body: Body,
) -> Result<Response, ApiError> {
    let (device, folder): (_, Folder) = asked(&state, &asset_id, &headers, body).await?;
    let request = FileRequest::List {
        path: checked_folder(&folder.path)?.to_owned(),
        show_hidden: folder.show_hidden,
    };
    let answers = state.ask_all(&device, request, QUICK).await?;
    whole_list(answers, &device).map(|list| no_store_json(StatusCode::OK, list))
}

pub(super) async fn search(
    State(state): State<FilesApiState>,
    Path(asset_id): Path<String>,
    headers: HeaderMap,
    body: Body,
) -> Result<Response, ApiError> {
    let (device, search): (_, Search) = asked(&state, &asset_id, &headers, body).await?;
    let request = FileRequest::Search {
        path: checked_folder(&search.path)?.to_owned(),
        text: search.text,
        show_hidden: search.show_hidden,
    };
    let answers = state.ask_all(&device, request, QUICK).await?;
    whole_list(answers, &device).map(|list| no_store_json(StatusCode::OK, list))
}

fn whole_list(answers: Vec<FileAnswer>, device: &Device) -> Result<FileList, ApiError> {
    let mut whole: Option<FileList> = None;
    for answer in answers {
        let FileAnswer::Files(part) = answer else {
            return Err(unexpected(device));
        };
        match &mut whole {
            None => whole = Some(part),
            Some(whole) => {
                whole.files.extend(part.files);
                whole.truncated |= part.truncated;
            }
        }
    }
    whole.ok_or_else(|| unexpected(device))
}

pub(super) async fn read(
    State(state): State<FilesApiState>,
    Path(asset_id): Path<String>,
    headers: HeaderMap,
    body: Body,
) -> Result<Response, ApiError> {
    let (device, file): (_, OnePath) = asked(&state, &asset_id, &headers, body).await?;
    let path = checked(&file.path)?.to_owned();
    let request = FileRequest::Peek {
        path: path.clone(),
        length: MAX_FILE_PART_BYTES,
    };
    let answer = state.ask(&device, request, QUICK).await;
    let preview = answer.and_then(|answer| {
        let FileAnswer::Peeked {
            size,
            modified,
            data,
        } = answer
        else {
            return Err(unexpected(&device));
        };
        let start = BASE64.decode(data.as_bytes());
        let start = start.map_err(|_| unexpected(&device))?;
        let truncated = size > start.len() as u64;
        let text = text_of(start, truncated).ok_or_else(|| {
            ApiError::conflict(format!("{path} is not a text file.")).with_code("not_text")
        })?;
        Ok(Preview {
            path: path.clone(),
            size,
            modified,
            text,
            truncated,
        })
    });
    let actor = access::actor();
    state
        .record(&actor, "file.view", &device, &path, preview.as_ref())
        .await;
    Ok(no_store_json(StatusCode::OK, preview?))
}

/// `None` when these are not the bytes of a text. A letter that is cut in two at the end of a
/// longer file is left out.
fn text_of(mut bytes: Vec<u8>, cut: bool) -> Option<String> {
    if bytes.contains(&0) {
        return None;
    }
    if let Err(err) = std::str::from_utf8(&bytes) {
        if err.error_len().is_some() || !cut {
            return None;
        }
        bytes.truncate(err.valid_up_to());
    }
    String::from_utf8(bytes).ok()
}

pub(super) async fn make_folder(
    State(state): State<FilesApiState>,
    Path(asset_id): Path<String>,
    headers: HeaderMap,
    body: Body,
) -> Result<Json<()>, ApiError> {
    let (device, folder): (_, OnePath) = asked(&state, &asset_id, &headers, body).await?;
    let path = checked(&folder.path)?.to_owned();
    let request = FileRequest::MakeFolder { path: path.clone() };
    state
        .change("file.folder.create", device, path, request, QUICK)
        .await
}

pub(super) async fn rename(
    State(state): State<FilesApiState>,
    Path(asset_id): Path<String>,
    headers: HeaderMap,
    body: Body,
) -> Result<Json<()>, ApiError> {
    let (device, names): (_, FromTo) = asked(&state, &asset_id, &headers, body).await?;
    let what = both(&names)?;
    let FromTo { from, to } = names;
    let request = FileRequest::Rename { from, to };
    state
        .change("file.rename", device, what, request, QUICK)
        .await
}

pub(super) async fn copy(
    State(state): State<FilesApiState>,
    Path(asset_id): Path<String>,
    headers: HeaderMap,
    body: Body,
) -> Result<Json<()>, ApiError> {
    let (device, names): (_, FromTo) = asked(&state, &asset_id, &headers, body).await?;
    let what = both(&names)?;
    let FromTo { from, to } = names;
    let request = FileRequest::Copy { from, to };
    state.change("file.copy", device, what, request, LONG).await
}

pub(super) async fn delete(
    State(state): State<FilesApiState>,
    Path(asset_id): Path<String>,
    headers: HeaderMap,
    body: Body,
) -> Result<Json<()>, ApiError> {
    let (device, file): (_, OnePath) = asked(&state, &asset_id, &headers, body).await?;
    let path = checked(&file.path)?.to_owned();
    let request = FileRequest::Delete { path: path.clone() };
    state
        .change("file.delete", device, path, request, LONG)
        .await
}

/// Both paths for the audit log.
fn both(names: &FromTo) -> Result<String, ApiError> {
    Ok(format!(
        "{} to {}",
        checked(&names.from)?,
        checked(&names.to)?
    ))
}

impl FilesApiState {
    /// Changes something and records it, also when the client is gone by then.
    async fn change(
        &self,
        action: &'static str,
        device: Device,
        what: String,
        request: FileRequest,
        limit: Duration,
    ) -> Result<Json<()>, ApiError> {
        let (state, actor) = (self.clone(), access::actor());
        let work = tokio::spawn(async move {
            let done = state.ask(&device, request, limit).await;
            state
                .record(&actor, action, &device, &what, done.as_ref())
                .await;
            done
        });
        match work.await {
            Ok(done) => done.map(|_| Json(())),
            Err(_) => Err(ApiError::internal("The Hub could not finish this.")),
        }
    }

    /// Writes to the audit log which file it was, and the reason when it failed.
    pub(super) async fn record<T>(
        &self,
        actor: &str,
        action: &str,
        device: &Device,
        what: &str,
        done: Result<&T, &ApiError>,
    ) {
        let (outcome, detail) = match done {
            Ok(_) => ("succeeded", what.to_owned()),
            Err(err) => ("failed", format!("{what}: {}", err.message())),
        };
        self.audit
            .record_for(actor, action, &device.id, outcome, &detail)
            .await;
    }
}
