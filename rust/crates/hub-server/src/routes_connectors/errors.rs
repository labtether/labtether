//! HTTP error response type and upstream connector error mappers.

use axum::Json;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use labtether_connector_docker::ConnectorError;
use labtether_connector_integrations::{HaError, ProbeError};
use labtether_connector_proxmox::ProxmoxError;
use labtether_connector_storage::StorageError;

use super::models::ErrorBody;

#[derive(Debug)]
pub(super) struct ApiError {
    status: StatusCode,
    message: String,
}

impl ApiError {
    pub(super) fn new(status: StatusCode, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
        }
    }

    pub(super) fn unauthorized() -> Self {
        Self::new(StatusCode::UNAUTHORIZED, "valid bearer token required")
    }

    pub(super) fn bad_request(message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, message)
    }

    pub(super) fn forbidden(message: impl Into<String>) -> Self {
        Self::new(StatusCode::FORBIDDEN, message)
    }

    pub(super) fn not_found(message: impl Into<String>) -> Self {
        Self::new(StatusCode::NOT_FOUND, message)
    }

    pub(super) fn conflict(message: impl Into<String>) -> Self {
        Self::new(StatusCode::CONFLICT, message)
    }

    pub(super) fn bad_gateway(message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_GATEWAY, message)
    }

    pub(super) fn timeout(message: impl Into<String>) -> Self {
        Self::new(StatusCode::GATEWAY_TIMEOUT, message)
    }

    pub(super) fn unavailable(message: impl Into<String>) -> Self {
        Self::new(StatusCode::SERVICE_UNAVAILABLE, message)
    }

    pub(super) fn internal(message: impl Into<String>) -> Self {
        Self::new(StatusCode::INTERNAL_SERVER_ERROR, message)
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (
            self.status,
            Json(ErrorBody {
                error: self.message,
            }),
        )
            .into_response()
    }
}

pub(super) fn map_proxmox_error(err: ProxmoxError) -> ApiError {
    match err {
        ProxmoxError::InvalidSegment { field, reason } => {
            ApiError::bad_request(format!("invalid {field}: {reason}"))
        }
        ProxmoxError::InvalidUrl(_) | ProxmoxError::InvalidCredentials(_) => {
            ApiError::bad_request("proxmox request is invalid")
        }
        ProxmoxError::Timeout => ApiError::timeout("proxmox request timed out"),
        ProxmoxError::Unauthorized { .. } => ApiError::bad_gateway("proxmox authentication failed"),
        ProxmoxError::HttpStatus { status: 404, .. } => {
            ApiError::not_found("proxmox resource not found")
        }
        ProxmoxError::HttpStatus { .. } => ApiError::bad_gateway("proxmox request failed"),
        ProxmoxError::ResponseTooLarge { .. } => {
            ApiError::bad_gateway("proxmox response exceeded size limit")
        }
        ProxmoxError::Decode(_) => ApiError::bad_gateway("proxmox returned invalid data"),
        ProxmoxError::Tls(_) | ProxmoxError::Transport(_) => {
            ApiError::bad_gateway("proxmox connection failed")
        }
    }
}

pub(super) fn map_docker_error(err: ConnectorError) -> ApiError {
    match err {
        ConnectorError::InvalidContainerId(msg)
        | ConnectorError::InvalidAction(msg)
        | ConnectorError::InvalidResourceId(msg) => ApiError::bad_request(msg),
        ConnectorError::InvalidUrl(_) | ConnectorError::InvalidCredential(_) => {
            ApiError::bad_request("docker request is invalid")
        }
        ConnectorError::Timeout => ApiError::timeout("docker request timed out"),
        ConnectorError::Unauthorized => ApiError::bad_gateway("docker authentication failed"),
        ConnectorError::HttpStatus { status: 404, .. } => {
            ApiError::not_found("docker resource not found")
        }
        ConnectorError::HttpStatus { status: 409, .. } => {
            ApiError::conflict("docker container state conflict")
        }
        ConnectorError::HttpStatus { .. } => ApiError::bad_gateway("docker request failed"),
        ConnectorError::ResponseTooLarge => {
            ApiError::bad_gateway("docker response exceeded size limit")
        }
        ConnectorError::Decode(_) => ApiError::bad_gateway("docker returned invalid data"),
        ConnectorError::Tls(_) | ConnectorError::Transport(_) => {
            ApiError::bad_gateway("docker connection failed")
        }
    }
}

pub(super) fn map_storage_error(label: &str, err: StorageError) -> ApiError {
    match err {
        StorageError::InvalidUrl(_)
        | StorageError::InvalidInput(_)
        | StorageError::InvalidCaPem(_) => {
            ApiError::bad_request(format!("{label} request is invalid"))
        }
        StorageError::Timeout => ApiError::timeout(format!("{label} request timed out")),
        StorageError::Unauthorized => {
            ApiError::bad_gateway(format!("{label} authentication failed"))
        }
        StorageError::HttpStatus { status: 404, .. } => {
            ApiError::not_found(format!("{label} resource not found"))
        }
        StorageError::HttpStatus { .. } => ApiError::bad_gateway(format!("{label} request failed")),
        StorageError::ResponseTooLarge => {
            ApiError::bad_gateway(format!("{label} response exceeded size limit"))
        }
        StorageError::EmptyResponse | StorageError::Decode(_) => {
            ApiError::bad_gateway(format!("{label} returned invalid data"))
        }
        StorageError::Transport(_) => ApiError::bad_gateway(format!("{label} connection failed")),
    }
}

pub(super) fn map_ha_error(err: HaError) -> ApiError {
    match err {
        HaError::InvalidUrl(_)
        | HaError::InvalidToken(_)
        | HaError::InvalidIdentifier { .. }
        | HaError::InvalidPayload(_) => ApiError::bad_request("home assistant request is invalid"),
        HaError::Timeout => ApiError::timeout("home assistant request timed out"),
        HaError::Unauthorized { .. } => {
            ApiError::bad_gateway("home assistant authentication failed")
        }
        HaError::HttpStatus { status: 404, .. } => {
            ApiError::not_found("home assistant resource not found")
        }
        HaError::HttpStatus { .. } => ApiError::bad_gateway("home assistant request failed"),
        HaError::ResponseTooLarge { .. } => {
            ApiError::bad_gateway("home assistant response exceeded size limit")
        }
        HaError::Decode(_) => ApiError::bad_gateway("home assistant returned invalid data"),
        HaError::Tls(_) | HaError::Transport(_) => {
            ApiError::bad_gateway("home assistant connection failed")
        }
    }
}

pub(super) fn map_probe_error(err: ProbeError) -> ApiError {
    match err {
        ProbeError::InvalidUrl(msg) => ApiError::bad_request(msg),
        ProbeError::SsrfBlocked(msg) => ApiError::forbidden(msg),
        ProbeError::Timeout => ApiError::timeout("probe timed out"),
        ProbeError::Tls(_) => ApiError::bad_gateway("probe TLS connection failed"),
        ProbeError::Transport(_) => ApiError::bad_gateway("probe connection failed"),
    }
}
