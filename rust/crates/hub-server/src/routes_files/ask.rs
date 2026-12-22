//! Asks a device about its files and turns what it says into an answer for a person.

use std::time::Duration;

use axum::http::StatusCode;
use labtether_protocol::{
    FileAnswer, FileFailure, FileFailureCode as Code, FileRequest, MAX_FILE_PATH_BYTES,
    canonical_enrollment_asset_id,
};

use super::FilesApiState;
use crate::http_util::ApiError;
use crate::ws_broker::NoFileAnswer;

const MAX_MESSAGE_CHARS: usize = 600;

/// The device of a request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Device {
    pub(super) id: String,
    pub(super) name: String,
}

impl FilesApiState {
    pub(super) async fn device(&self, asset_id: &str) -> Result<Device, ApiError> {
        let id = canonical_enrollment_asset_id(asset_id);
        let known = self.devices.find(&id).await;
        let known = known.ok_or_else(|| ApiError::not_found("The Hub has no such device."))?;
        let name = known.name.trim();
        Ok(Device {
            name: if name.is_empty() { &id } else { name }.to_owned(),
            id,
        })
    }

    /// Asks for one thing and returns the answer. A device that says no is an error.
    pub(super) async fn ask(
        &self,
        device: &Device,
        request: FileRequest,
        limit: Duration,
    ) -> Result<FileAnswer, ApiError> {
        let mut answers = self.ask_all(device, request, limit).await?;
        answers.pop().ok_or_else(|| unexpected(device))
    }

    pub(super) async fn ask_all(
        &self,
        device: &Device,
        request: FileRequest,
        limit: Duration,
    ) -> Result<Vec<FileAnswer>, ApiError> {
        let asked = self.agents.ask_files(&device.id, request, limit).await;
        let asked = asked.map_err(|why| no_answer(why, device))?;
        let answers = asked.answers().await;
        accepted(answers.map_err(|why| no_answer(why, device))?)
    }
}

/// The answers, unless the device said no.
pub(super) fn accepted(answers: Vec<FileAnswer>) -> Result<Vec<FileAnswer>, ApiError> {
    match answers.last() {
        Some(FileAnswer::Failed(failure)) => Err(refusal(failure)),
        _ => Ok(answers),
    }
}

pub(super) fn no_answer(why: NoFileAnswer, device: &Device) -> ApiError {
    let name = &device.name;
    match why {
        NoFileAnswer::NotConnected => {
            ApiError::conflict(format!("{name} is not connected.")).with_code("not_connected")
        }
        NoFileAnswer::NotOffered => {
            ApiError::conflict(format!("{name} does not offer its files.")).with_code("not_offered")
        }
        NoFileAnswer::Lost => ApiError::bad_gateway(format!("The connection to {name} was lost."))
            .with_code("connection_lost"),
        NoFileAnswer::Late => {
            ApiError::gateway_timeout(format!("No answer from {name}.")).with_code("no_answer")
        }
    }
}

pub(super) fn unexpected(device: &Device) -> ApiError {
    let message = format!("The answer of {} could not be read.", device.name);
    ApiError::bad_gateway(message)
}

/// The agent's own sentence, with a status and a code that a program can act on.
fn refusal(failure: &FileFailure) -> ApiError {
    let (status, code) = match failure.code {
        Code::NotFound => (StatusCode::NOT_FOUND, "not_found"),
        // Not 403, which says that the person who asked may not.
        Code::NotAllowed => (StatusCode::CONFLICT, "not_allowed"),
        Code::Outside => (StatusCode::CONFLICT, "outside"),
        Code::Exists => (StatusCode::CONFLICT, "exists"),
        Code::WrongKind => (StatusCode::CONFLICT, "wrong_kind"),
        Code::BadRequest => (StatusCode::BAD_REQUEST, "bad_request"),
        Code::NoSpace => (StatusCode::INSUFFICIENT_STORAGE, "no_space"),
        Code::ReadOnly => (StatusCode::CONFLICT, "read_only"),
        Code::TooLarge => (StatusCode::PAYLOAD_TOO_LARGE, "too_large"),
        Code::Changed => (StatusCode::CONFLICT, "changed"),
        Code::Busy => (StatusCode::TOO_MANY_REQUESTS, "busy"),
        Code::Failed => (StatusCode::BAD_GATEWAY, "failed"),
    };
    let message: String = failure
        .message
        .chars()
        .filter(|c| !c.is_control())
        .take(MAX_MESSAGE_CHARS)
        .collect();
    ApiError::new(status, message).with_code(code)
}

/// Checks a path before anything is sent. The agent checks it again.
pub(super) fn checked(path: &str) -> Result<&str, ApiError> {
    let refused = if !path.starts_with('/') {
        "A path starts with /."
    } else if path.len() > MAX_FILE_PATH_BYTES {
        "The path is too long."
    } else if path.chars().any(char::is_control) {
        "The path holds a character that LabTether cannot use."
    } else if path.split(['/', '\\']).any(|part| part == "..") {
        "The path must not contain \"..\"."
    } else {
        return Ok(path);
    };
    Err(ApiError::bad_request(refused).with_code("bad_request"))
}

/// Like [`checked`]. An empty path is the first folder that the device offers.
pub(super) fn checked_folder(path: &str) -> Result<&str, ApiError> {
    if path.is_empty() {
        Ok(path)
    } else {
        checked(path)
    }
}
