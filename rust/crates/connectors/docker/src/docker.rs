//! Docker Engine HTTP/HTTPS API client with post-quantum TLS support.

use std::time::Duration;

use http::Method;
use http::header::HeaderValue;
use rustls::RootCertStore;
use url::Url;

use crate::access::ClientIdentity;
use crate::models::{
    ContainerAction, DockerContainer, DockerContainerInspect, DockerImage, DockerVersion,
};
use crate::{
    ConnectorError, DEFAULT_TIMEOUT, HttpClient, build_http_client, build_http_client_with_roots,
    decode_list, execute_request, join_url, validate_base_url,
};

/// Validates a Docker container ID strictly as 12 to 64 ASCII hex characters.
///
/// Rejects empty strings, path separators, traversal sequences, query/fragment
/// markers, whitespace, and non-hex characters.
pub fn validate_container_id(id: &str) -> Result<&str, ConnectorError> {
    if !(12..=64).contains(&id.len()) || !id.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(ConnectorError::InvalidContainerId(
            "This is not a container ID.".to_owned(),
        ));
    }
    Ok(id)
}

/// Client for the Docker Engine HTTP/HTTPS API.
#[derive(Debug, Clone)]
pub struct DockerClient {
    pub(crate) base_url: Url,
    pub(crate) timeout: Duration,
    pub(crate) http: HttpClient,
    /// What Portainer asks for when it stands in between. The header never shows its value.
    api_key: Option<HeaderValue>,
}

impl DockerClient {
    /// Creates a client using host root certificates and post-quantum-preferred TLS.
    pub fn new(base_url: &str) -> Result<Self, ConnectorError> {
        Self::with_tls(base_url, None, false)
    }

    /// Creates a client with an optional custom CA PEM bundle and `strict_pq` flag.
    ///
    /// When `strict_pq` is `true`, TLS 1.3 connections fail unless the peer negotiates
    /// `X25519MLKEM768`.
    pub fn with_tls(
        base_url: &str,
        ca_pem: Option<&[u8]>,
        strict_pq: bool,
    ) -> Result<Self, ConnectorError> {
        Self::with_identity(base_url, ca_pem, None, strict_pq)
    }

    /// Like [`Self::with_tls`], and shows `identity` when the host asks who connects.
    pub fn with_identity(
        base_url: &str,
        ca_pem: Option<&[u8]>,
        identity: Option<&ClientIdentity>,
        strict_pq: bool,
    ) -> Result<Self, ConnectorError> {
        let base_url = validate_base_url(base_url)?;
        let http = build_http_client(ca_pem, identity, strict_pq)?;
        Ok(Self {
            base_url,
            timeout: DEFAULT_TIMEOUT,
            http,
            api_key: None,
        })
    }

    /// Creates a client with explicit trust anchors and `strict_pq` policy.
    pub fn with_root_certs(
        base_url: &str,
        roots: RootCertStore,
        strict_pq: bool,
    ) -> Result<Self, ConnectorError> {
        let base_url = validate_base_url(base_url)?;
        let http = build_http_client_with_roots(roots, None, strict_pq)?;
        Ok(Self {
            base_url,
            timeout: DEFAULT_TIMEOUT,
            http,
            api_key: None,
        })
    }

    pub(crate) fn behind(
        base_url: Url,
        http: HttpClient,
        api_key: HeaderValue,
        timeout: Duration,
    ) -> Self {
        Self {
            base_url,
            timeout,
            http,
            api_key: Some(api_key),
        }
    }

    pub(crate) const fn key(&self) -> Option<&HeaderValue> {
        self.api_key.as_ref()
    }

    /// Sets the per-request timeout. Zero durations are ignored.
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        if !timeout.is_zero() {
            self.timeout = timeout;
        }
        self
    }

    /// Returns the normalized base URL.
    pub fn base_url(&self) -> &Url {
        &self.base_url
    }

    /// Reads the Docker version via `GET /version`. Another kind of server fails to decode.
    pub async fn version(&self) -> Result<DockerVersion, ConnectorError> {
        let target = join_url(&self.base_url, "version")?;
        let body =
            execute_request(&self.http, Method::GET, &target, self.key(), self.timeout).await?;
        Ok(serde_json::from_slice(&body)?)
    }

    /// Lists containers via `GET /containers/json?all={all}`.
    pub async fn list_containers(&self, all: bool) -> Result<Vec<DockerContainer>, ConnectorError> {
        let path = if all {
            "containers/json?all=true"
        } else {
            "containers/json?all=false"
        };
        let target = join_url(&self.base_url, path)?;
        let body =
            execute_request(&self.http, Method::GET, &target, self.key(), self.timeout).await?;
        decode_list(&body)
    }

    /// Inspects a single container via `GET /containers/{id}/json`.
    pub async fn inspect_container(
        &self,
        id: &str,
    ) -> Result<DockerContainerInspect, ConnectorError> {
        let validated = validate_container_id(id)?;
        let target = join_url(&self.base_url, &format!("containers/{validated}/json"))?;
        let body =
            execute_request(&self.http, Method::GET, &target, self.key(), self.timeout).await?;
        Ok(serde_json::from_slice(&body)?)
    }

    /// Runs `start`, `stop`, or `restart` via `POST /containers/{id}/{action}`.
    pub async fn container_action(
        &self,
        id: &str,
        action: ContainerAction,
    ) -> Result<(), ConnectorError> {
        let validated = validate_container_id(id)?;
        let path = format!("containers/{validated}/{}", action.as_str());
        let target = join_url(&self.base_url, &path)?;
        execute_request(&self.http, Method::POST, &target, self.key(), self.timeout).await?;
        Ok(())
    }

    /// Lists images via `GET /images/json`.
    pub async fn list_images(&self) -> Result<Vec<DockerImage>, ConnectorError> {
        let target = join_url(&self.base_url, "images/json")?;
        let body =
            execute_request(&self.http, Method::GET, &target, self.key(), self.timeout).await?;
        decode_list(&body)
    }
}
