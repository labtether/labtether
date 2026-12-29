//! Typed post-quantum HTTPS clients for the Docker Engine and Portainer APIs.

#![forbid(unsafe_code)]

mod access;
mod container_logs;
mod containers;
mod details;
mod docker;
mod images;
mod models;
mod portainer;
mod reason;

use std::time::Duration;

use http::header::{ACCEPT, CONTENT_LENGTH, CONTENT_TYPE, HeaderName, HeaderValue};
use http::{Method, Request, Response, StatusCode};
use http_body_util::{BodyExt, Full};
use hyper::body::{Bytes, Incoming};
use hyper_rustls::{HttpsConnector, HttpsConnectorBuilder};
use hyper_util::client::legacy::Client;
use hyper_util::client::legacy::connect::HttpConnector;
use hyper_util::rt::TokioExecutor;
use labtether_pq_crypto::{native_root_cert_store, pq_client_config, root_cert_store_from_pem};
use rustls::{ClientConfig, RootCertStore};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use thiserror::Error;
use url::Url;

pub use access::{ClientIdentity, DockerAddress};
pub use container_logs::{LogLine, LogRequest, LogStream};
pub use containers::Recreation;
pub use details::{ContainerDetails, ContainerUsage, EnvVariable, MountPoint, NetworkAttachment};
pub use docker::{DockerClient, validate_container_id};
pub use images::{
    ImageDetails, ImageReference, NetworkSummary, PullProgress, RegistryCredentials,
    validate_image_id,
};
pub use models::{
    ContainerAction, ContainerPort, DockerContainer, DockerContainerConfig, DockerContainerInspect,
    DockerContainerState, DockerImage, DockerVersion, PortainerEndpoint, PortainerStack,
    PortainerStackGitConfig, PortainerStatus,
};
pub use portainer::PortainerClient;
pub use reason::plain_reason;

/// Maximum response payload accepted by Docker and Portainer clients (4 MiB).
pub const MAX_RESPONSE_BYTES: usize = 4 * 1024 * 1024;

pub(crate) const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);
pub(crate) const API_KEY_HEADER: HeaderName = HeaderName::from_static("x-api-key");

const MAX_ERROR_MESSAGE_CHARS: usize = 512;

pub(crate) type HttpClient = Client<HttpsConnector<HttpConnector>, Full<Bytes>>;

/// Errors returned by [`DockerClient`] and [`PortainerClient`].
#[derive(Debug, Error)]
pub enum ConnectorError {
    #[error("invalid connector url: {0}")]
    InvalidUrl(String),
    #[error("invalid container id: {0}")]
    InvalidContainerId(String),
    #[error("invalid container action: {0}")]
    InvalidAction(String),
    #[error("invalid resource id: {0}")]
    InvalidResourceId(String),
    #[error("invalid credential: {0}")]
    InvalidCredential(String),
    #[error("tls configuration failed: {0}")]
    Tls(String),
    #[error("transport failure: {0}")]
    Transport(String),
    #[error("request timed out")]
    Timeout,
    #[error("authentication failed")]
    Unauthorized,
    #[error("upstream returned status {status}: {message}")]
    HttpStatus { status: u16, message: String },
    #[error("response exceeded 4 MiB limit")]
    ResponseTooLarge,
    #[error("invalid json payload: {0}")]
    Decode(#[from] serde_json::Error),
}

#[derive(Deserialize)]
struct ApiErrorBody {
    #[serde(default)]
    message: String,
    #[serde(default)]
    details: String,
}

pub(crate) fn validate_base_url(base_url: &str) -> Result<Url, ConnectorError> {
    let trimmed = base_url.trim();
    if trimmed.starts_with("http:///") || trimmed.starts_with("https:///") {
        return Err(ConnectorError::InvalidUrl(
            "url is missing a host".to_owned(),
        ));
    }
    let mut parsed =
        Url::parse(trimmed).map_err(|err| ConnectorError::InvalidUrl(err.to_string()))?;
    if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
        return Err(ConnectorError::InvalidUrl(
            "url must use http or https with a host".to_owned(),
        ));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(ConnectorError::InvalidUrl(
            "url must not embed credentials".to_owned(),
        ));
    }
    if parsed.query().is_some() || parsed.fragment().is_some() {
        return Err(ConnectorError::InvalidUrl(
            "url must not include query or fragment".to_owned(),
        ));
    }
    if !parsed.path().ends_with('/') {
        let normalized = format!("{}/", parsed.path());
        parsed.set_path(&normalized);
    }
    Ok(parsed)
}

pub(crate) fn build_http_client(
    ca_pem: Option<&[u8]>,
    identity: Option<&ClientIdentity>,
    strict_pq: bool,
) -> Result<HttpClient, ConnectorError> {
    let roots = match ca_pem {
        Some(pem) => {
            root_cert_store_from_pem(pem).map_err(|err| ConnectorError::Tls(err.to_string()))?
        }
        None => native_root_cert_store().unwrap_or_else(|_| RootCertStore::empty()),
    };
    build_http_client_with_roots(roots, identity, strict_pq)
}

pub(crate) fn build_http_client_with_roots(
    roots: RootCertStore,
    identity: Option<&ClientIdentity>,
    strict_pq: bool,
) -> Result<HttpClient, ConnectorError> {
    let mut tls_config =
        pq_client_config(roots, strict_pq).map_err(|err| ConnectorError::Tls(err.to_string()))?;
    if let Some(identity) = identity {
        access::use_identity(&mut tls_config, identity)?;
    }
    Ok(client_with(tls_config))
}

pub(crate) fn client_with(tls_config: ClientConfig) -> HttpClient {
    let connector = HttpsConnectorBuilder::new()
        .with_tls_config(tls_config)
        .https_or_http()
        .enable_http1()
        .build();
    Client::builder(TokioExecutor::new()).build(connector)
}

pub(crate) fn join_url(base: &Url, relative_path: &str) -> Result<Url, ConnectorError> {
    base.join(relative_path)
        .map_err(|err| ConnectorError::InvalidUrl(err.to_string()))
}

pub(crate) fn validate_positive_id(label: &str, id: i64) -> Result<i64, ConnectorError> {
    if id <= 0 {
        return Err(ConnectorError::InvalidResourceId(format!(
            "{label} must be positive"
        )));
    }
    Ok(id)
}

pub(crate) fn decode_list<T: DeserializeOwned>(body: &[u8]) -> Result<Vec<T>, ConnectorError> {
    let items: Option<Vec<T>> = serde_json::from_slice(body)?;
    Ok(items.unwrap_or_default())
}

pub(crate) async fn execute_request(
    http: &HttpClient,
    method: Method,
    target: &Url,
    api_key: Option<&HeaderValue>,
    timeout: Duration,
) -> Result<Vec<u8>, ConnectorError> {
    tokio::time::timeout(timeout, send_once(http, method, target, api_key))
        .await
        .map_err(|_| ConnectorError::Timeout)?
}

async fn send_once(
    http: &HttpClient,
    method: Method,
    target: &Url,
    api_key: Option<&HeaderValue>,
) -> Result<Vec<u8>, ConnectorError> {
    let answer = open(http, method, target, api_key, None).await?;
    read_body_bounded(answer.into_body(), MAX_RESPONSE_BYTES).await
}

/// Sends a request and returns the answer as soon as its head is there. A refusal is an error
/// with the reason that the server gave.
pub(crate) async fn open(
    http: &HttpClient,
    method: Method,
    target: &Url,
    api_key: Option<&HeaderValue>,
    json: Option<Vec<u8>>,
) -> Result<Response<Incoming>, ConnectorError> {
    open_with_headers(http, method, target, api_key, &[], json).await
}

pub(crate) async fn open_with_headers(
    http: &HttpClient,
    method: Method,
    target: &Url,
    api_key: Option<&HeaderValue>,
    extra_headers: &[(HeaderName, HeaderValue)],
    json: Option<Vec<u8>>,
) -> Result<Response<Incoming>, ConnectorError> {
    let mut builder = Request::builder()
        .method(method)
        .uri(target.as_str())
        .header(ACCEPT, "application/json");
    if let Some(key) = api_key {
        builder = builder.header(API_KEY_HEADER, key.clone());
    }
    for (name, value) in extra_headers {
        builder = builder.header(name.clone(), value.clone());
    }
    if json.is_some() {
        builder = builder.header(CONTENT_TYPE, "application/json");
    }
    let req = builder
        .body(Full::new(Bytes::from(json.unwrap_or_default())))
        .map_err(|err| ConnectorError::Transport(err.to_string()))?;

    let resp = http
        .request(req)
        .await
        .map_err(|err| access::connection_error(&err))?;
    let status = resp.status();
    let declared_too_large = resp
        .headers()
        .get(CONTENT_LENGTH)
        .and_then(|value| value.to_str().ok())
        .and_then(|raw| raw.parse::<usize>().ok())
        .is_some_and(|len| len > MAX_RESPONSE_BYTES);
    if declared_too_large {
        return Err(ConnectorError::ResponseTooLarge);
    }
    if status.is_success() {
        return Ok(resp);
    }
    let body = read_body_bounded(resp.into_body(), MAX_RESPONSE_BYTES).await?;
    if status == StatusCode::UNAUTHORIZED || status == StatusCode::FORBIDDEN {
        return Err(ConnectorError::Unauthorized);
    }
    Err(ConnectorError::HttpStatus {
        status: status.as_u16(),
        message: format_error_message(&body),
    })
}

async fn read_body_bounded(mut body: Incoming, limit: usize) -> Result<Vec<u8>, ConnectorError> {
    let mut buf = Vec::new();
    while let Some(frame_result) = body.frame().await {
        let frame = frame_result.map_err(|err| access::connection_error(&err))?;
        if let Ok(data) = frame.into_data() {
            let next_len = buf
                .len()
                .checked_add(data.len())
                .ok_or(ConnectorError::ResponseTooLarge)?;
            if next_len > limit {
                return Err(ConnectorError::ResponseTooLarge);
            }
            buf.extend_from_slice(&data);
        }
    }
    Ok(buf)
}

fn format_error_message(body: &[u8]) -> String {
    if let Ok(parsed) = serde_json::from_slice::<ApiErrorBody>(body) {
        let details = parsed.details.trim();
        if !details.is_empty() {
            return truncate_chars(details, MAX_ERROR_MESSAGE_CHARS);
        }
        let message = parsed.message.trim();
        if !message.is_empty() {
            return truncate_chars(message, MAX_ERROR_MESSAGE_CHARS);
        }
    }
    let text = String::from_utf8_lossy(body);
    truncate_chars(text.trim(), MAX_ERROR_MESSAGE_CHARS)
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    let mut iter = text.chars();
    let prefix: String = iter.by_ref().take(max_chars).collect();
    if iter.next().is_some() {
        format!("{prefix}...")
    } else {
        prefix
    }
}
