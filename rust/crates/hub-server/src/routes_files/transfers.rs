//! Files that come and go in parts. The Hub holds one part of each, never a whole file.

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Duration;

use axum::Json;
use axum::body::{Body, to_bytes};
use axum::extract::{Path, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use data_encoding::BASE64;
use labtether_protocol::{FileAnswer, FileRequest, MAX_FILE_PART_BYTES};
use serde::{Deserialize, Serialize};

use super::FilesApiState;
use super::ask::{accepted, checked, no_answer, unexpected};
use super::single::{MAX_BODY_BYTES, OnePath};
use super::table::{Transfer, Way};
use crate::http_util::{ApiError, read_json_body};

/// Most bytes of a file in one request.
pub const MAX_PART_BYTES: usize = 2 * 1024 * 1024;
/// Parts that are sent to a device before it has answered the first.
const ON_THE_WAY: usize = 8;
const PART_LIMIT: Duration = Duration::from_secs(60);
/// The device writes the last bytes of a large file to its disk.
const FINISH_LIMIT: Duration = Duration::from_secs(180);

#[derive(Debug, Serialize)]
pub(super) struct Opened {
    id: String,
    size: u64,
    /// Most bytes that one request takes or returns.
    part_bytes: usize,
}

#[derive(Debug, Serialize)]
pub(super) struct Finished {
    size: u64,
    sha256: String,
}

#[derive(Debug, Deserialize)]
struct NewUpload {
    path: String,
    size: u64,
    #[serde(default)]
    overwrite: bool,
}

#[derive(Debug, Deserialize)]
struct Checksum {
    sha256: String,
}

type Which = Path<(String, String)>;

pub(super) async fn open_download(
    State(state): State<FilesApiState>,
    Path(asset_id): Path<String>,
    headers: HeaderMap,
    body: Body,
) -> Result<Json<Opened>, ApiError> {
    state.check(&headers)?;
    let wanted: OnePath = read_json_body(body, MAX_BODY_BYTES).await?;
    let path = checked(&wanted.path)?.to_owned();
    let device = state.device(&asset_id).await?;
    let transfer = state.begin_transfer(Way::Download, device, path)?;
    let request = FileRequest::OpenRead {
        transfer: transfer.id.clone(),
        path: transfer.path.clone(),
    };
    state.open(&transfer, request).await
}

pub(super) async fn open_upload(
    State(state): State<FilesApiState>,
    Path(asset_id): Path<String>,
    headers: HeaderMap,
    body: Body,
) -> Result<Json<Opened>, ApiError> {
    state.check(&headers)?;
    let new: NewUpload = read_json_body(body, MAX_BODY_BYTES).await?;
    let path = checked(&new.path)?.to_owned();
    let device = state.device(&asset_id).await?;
    let transfer = state.begin_transfer(Way::Upload, device, path)?;
    let request = FileRequest::OpenWrite {
        transfer: transfer.id.clone(),
        path: transfer.path.clone(),
        size: new.size,
        overwrite: new.overwrite,
    };
    state.open(&transfer, request).await
}

/// Where a part starts, from the address that asked for it.
fn offset(uri: &Uri) -> Result<u64, ApiError> {
    let pairs = uri.query().unwrap_or_default().split('&');
    pairs
        .filter_map(|pair| pair.strip_prefix("offset="))
        .find_map(|value| value.parse().ok())
        .ok_or_else(|| ApiError::bad_request("The start of this part is missing."))
}

pub(super) async fn download_part(
    State(state): State<FilesApiState>,
    Path((asset_id, id)): Which,
    uri: Uri,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    state.check(&headers)?;
    let offset = offset(&uri)?;
    let transfer = state.transfer(Way::Download, &asset_id, &id)?;
    let mut progress = transfer.begin()?;
    if offset != progress.position {
        return Err(state.fail(&transfer, out_of_order()));
    }
    let left = progress.size - progress.position;
    let wanted = usize::try_from(left).map_or(MAX_PART_BYTES, |left| left.min(MAX_PART_BYTES));
    let requests = (0..wanted)
        .step_by(MAX_FILE_PART_BYTES)
        .map(|from| FileRequest::Read {
            transfer: transfer.id.clone(),
            offset: offset + from as u64,
            length: MAX_FILE_PART_BYTES.min(wanted - from),
        });
    let mut bytes = Vec::with_capacity(wanted);
    let read = state.pipeline(&transfer, requests, |answer| {
        let FileAnswer::Data { data } = answer else {
            return false;
        };
        let part = BASE64.decode(data.as_bytes()).unwrap_or_default();
        bytes.extend_from_slice(&part);
        !part.is_empty()
    });
    if let Err(err) = read.await {
        return Err(state.fail(&transfer, err));
    }
    if bytes.len() != wanted {
        return Err(state.fail(&transfer, unexpected(&transfer.device)));
    }
    progress.position += wanted as u64;
    let headers = [
        (
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/octet-stream"),
        ),
        (header::CACHE_CONTROL, HeaderValue::from_static("no-store")),
    ];
    Ok((headers, bytes).into_response())
}

pub(super) async fn upload_part(
    State(state): State<FilesApiState>,
    Path((asset_id, id)): Which,
    uri: Uri,
    headers: HeaderMap,
    body: Body,
) -> Result<StatusCode, ApiError> {
    state.check(&headers)?;
    let start = offset(&uri)?;
    let transfer = state.transfer(Way::Upload, &asset_id, &id)?;
    let mut progress = transfer.begin()?;
    let body = tokio::time::timeout(PART_LIMIT, to_bytes(body, MAX_PART_BYTES)).await;
    let part = match body {
        Ok(Ok(part)) => part,
        Ok(Err(_)) => {
            let message = "This part did not arrive, or it is larger than 2 MB.";
            return Err(state.fail(&transfer, ApiError::payload_too_large(message)));
        }
        Err(_) => {
            let message = "This part took too long to arrive.";
            return Err(state.fail(&transfer, ApiError::gateway_timeout(message)));
        }
    };
    let after = start.saturating_add(part.len() as u64);
    if start != progress.position || part.is_empty() || after > progress.size {
        return Err(state.fail(&transfer, out_of_order()));
    }
    let requests = part.chunks(MAX_FILE_PART_BYTES).scan(start, |next, chunk| {
        let offset = *next;
        *next += chunk.len() as u64;
        Some(FileRequest::Write {
            transfer: transfer.id.clone(),
            offset,
            data: BASE64.encode(chunk),
        })
    });
    let written = state.pipeline(&transfer, requests, |answer| answer == FileAnswer::Done);
    if let Err(err) = written.await {
        return Err(state.fail(&transfer, err));
    }
    progress.position = after;
    Ok(StatusCode::NO_CONTENT)
}

pub(super) async fn finish_download(
    State(state): State<FilesApiState>,
    Path((asset_id, id)): Which,
    headers: HeaderMap,
) -> Result<Json<Finished>, ApiError> {
    state.check(&headers)?;
    let transfer = state.transfer(Way::Download, &asset_id, &id)?;
    state.finish(transfer, None).await
}

pub(super) async fn finish_upload(
    State(state): State<FilesApiState>,
    Path((asset_id, id)): Which,
    headers: HeaderMap,
    body: Body,
) -> Result<Json<Finished>, ApiError> {
    state.check(&headers)?;
    let sent: Checksum = read_json_body(body, MAX_BODY_BYTES).await?;
    let transfer = state.transfer(Way::Upload, &asset_id, &id)?;
    state.finish(transfer, Some(sent.sha256)).await
}

pub(super) async fn cancel_download(
    State(state): State<FilesApiState>,
    Path((asset_id, id)): Which,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    state.check(&headers)?;
    let transfer = state.transfer(Way::Download, &asset_id, &id)?;
    state.cancel(transfer).await
}

pub(super) async fn cancel_upload(
    State(state): State<FilesApiState>,
    Path((asset_id, id)): Which,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    state.check(&headers)?;
    let transfer = state.transfer(Way::Upload, &asset_id, &id)?;
    state.cancel(transfer).await
}

fn out_of_order() -> ApiError {
    ApiError::conflict("The parts of the file came in the wrong order.").with_code("changed")
}

impl FilesApiState {
    async fn open(
        &self,
        transfer: &Arc<Transfer>,
        request: FileRequest,
    ) -> Result<Json<Opened>, ApiError> {
        let mut progress = transfer.begin()?;
        let new_size = match &request {
            FileRequest::OpenWrite { size, .. } => Some(*size),
            _ => None,
        };
        let answer = self.ask(&transfer.device, request, PART_LIMIT).await;
        let answer = answer.map_err(|err| self.fail(transfer, err))?;
        progress.size = match (answer, new_size) {
            (FileAnswer::Opened { size, .. }, None) => size,
            (FileAnswer::Done, Some(size)) => size,
            _ => return Err(self.fail(transfer, unexpected(&transfer.device))),
        };
        Ok(Json(Opened {
            id: transfer.id.clone(),
            size: progress.size,
            part_bytes: MAX_PART_BYTES,
        }))
    }

    /// Sends requests ahead of their answers, a few at a time, and hands on each answer in
    /// order. `take` returns `false` for an answer that does not fit.
    async fn pipeline(
        &self,
        transfer: &Transfer,
        requests: impl Iterator<Item = FileRequest>,
        mut take: impl FnMut(FileAnswer) -> bool,
    ) -> Result<(), ApiError> {
        let device = &transfer.device;
        let mut requests = requests.fuse();
        let mut asked = VecDeque::with_capacity(ON_THE_WAY);
        loop {
            while asked.len() < ON_THE_WAY
                && let Some(request) = requests.next()
            {
                let sent = self.agents.ask_files(&device.id, request, PART_LIMIT);
                asked.push_back(sent.await.map_err(|why| no_answer(why, device))?);
            }
            let Some(first) = asked.pop_front() else {
                return Ok(());
            };
            let answers = first.answers().await;
            let answers = accepted(answers.map_err(|why| no_answer(why, device))?)?;
            for answer in answers {
                if !take(answer) {
                    return Err(unexpected(device));
                }
            }
        }
    }

    /// Ends a transfer with its last byte, also when the client is gone by then.
    async fn finish(
        &self,
        transfer: Arc<Transfer>,
        sha256: Option<String>,
    ) -> Result<Json<Finished>, ApiError> {
        let state = self.clone();
        let work = tokio::spawn(async move {
            let _whole = transfer.begin()?;
            let request = FileRequest::Finish {
                transfer: transfer.id.clone(),
                sha256,
            };
            let answer = state.ask(&transfer.device, request, FINISH_LIMIT).await;
            let done = answer.and_then(|answer| match answer {
                FileAnswer::Finished { size, sha256 } => Ok(Finished { size, sha256 }),
                _ => Err(unexpected(&transfer.device)),
            });
            let result = done.as_ref().map(|it| it.size);
            state.end(&transfer, result).await;
            done
        });
        match work.await {
            Ok(done) => done.map(Json),
            Err(_) => Err(ApiError::internal("The Hub could not finish this.")),
        }
    }

    async fn cancel(&self, transfer: Arc<Transfer>) -> Result<StatusCode, ApiError> {
        let state = self.clone();
        let work = tokio::spawn(async move {
            let why = ApiError::conflict("It was stopped.");
            state.end(&transfer, Err(&why)).await;
        });
        let _ = work.await;
        Ok(StatusCode::NO_CONTENT)
    }
}
