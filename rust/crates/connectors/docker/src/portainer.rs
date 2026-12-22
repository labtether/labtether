//! Portainer HTTP/HTTPS API client with `X-API-Key` auth and post-quantum TLS support.

use std::fmt;
use std::time::Duration;

use http::Method;
use http::header::HeaderValue;
use rustls::{ClientConfig, RootCertStore};
use url::Url;

use crate::docker::DockerClient;
use crate::models::{PortainerEndpoint, PortainerStack, PortainerStatus};
use crate::{
    ConnectorError, DEFAULT_TIMEOUT, HttpClient, build_http_client, build_http_client_with_roots,
    client_with, decode_list, execute_request, join_url, validate_base_url, validate_positive_id,
};

fn build_api_key_header(api_key: &str) -> Result<HeaderValue, ConnectorError> {
    let trimmed = api_key.trim();
    if trimmed.is_empty() {
        return Err(ConnectorError::InvalidCredential(
            "api key must not be empty".to_owned(),
        ));
    }
    let mut header = HeaderValue::from_str(trimmed).map_err(|_| {
        ConnectorError::InvalidCredential("api key contains invalid header characters".to_owned())
    })?;
    header.set_sensitive(true);
    Ok(header)
}

/// Client for the Portainer REST API authenticated with `X-API-Key`.
#[derive(Clone)]
pub struct PortainerClient {
    base_url: Url,
    api_key: HeaderValue,
    timeout: Duration,
    http: HttpClient,
}

impl fmt::Debug for PortainerClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PortainerClient")
            .field("base_url", &self.base_url.as_str())
            .field("api_key", &"<redacted>")
            .field("timeout", &self.timeout)
            .finish()
    }
}

impl PortainerClient {
    /// Creates a client using host root certificates and post-quantum-preferred TLS.
    pub fn new(base_url: &str, api_key: impl AsRef<str>) -> Result<Self, ConnectorError> {
        Self::with_tls(base_url, api_key, None, false)
    }

    /// Creates a client with an optional custom CA PEM bundle and `strict_pq` flag.
    ///
    /// When `strict_pq` is `true`, TLS 1.3 connections fail unless the peer negotiates
    /// `X25519MLKEM768`.
    pub fn with_tls(
        base_url: &str,
        api_key: impl AsRef<str>,
        ca_pem: Option<&[u8]>,
        strict_pq: bool,
    ) -> Result<Self, ConnectorError> {
        let base_url = validate_base_url(base_url)?;
        let api_key = build_api_key_header(api_key.as_ref())?;
        let http = build_http_client(ca_pem, None, strict_pq)?;
        Ok(Self {
            base_url,
            api_key,
            timeout: DEFAULT_TIMEOUT,
            http,
        })
    }

    /// Creates a client with explicit trust anchors and `strict_pq` policy.
    pub fn with_root_certs(
        base_url: &str,
        api_key: impl AsRef<str>,
        roots: RootCertStore,
        strict_pq: bool,
    ) -> Result<Self, ConnectorError> {
        let base_url = validate_base_url(base_url)?;
        let api_key = build_api_key_header(api_key.as_ref())?;
        let http = build_http_client_with_roots(roots, None, strict_pq)?;
        Ok(Self {
            base_url,
            api_key,
            timeout: DEFAULT_TIMEOUT,
            http,
        })
    }

    /// Creates a client that trusts what `tls_config` trusts.
    pub fn with_tls_config(
        base_url: &str,
        api_key: impl AsRef<str>,
        tls_config: ClientConfig,
    ) -> Result<Self, ConnectorError> {
        Ok(Self {
            base_url: validate_base_url(base_url)?,
            api_key: build_api_key_header(api_key.as_ref())?,
            timeout: DEFAULT_TIMEOUT,
            http: client_with(tls_config),
        })
    }

    /// The Docker API of one environment, which Portainer passes on at
    /// `/api/endpoints/{id}/docker/`.
    pub fn docker(&self, endpoint_id: i64) -> Result<DockerClient, ConnectorError> {
        let id = validate_positive_id("endpoint id", endpoint_id)?;
        let base_url = join_url(&self.base_url, &format!("api/endpoints/{id}/docker/"))?;
        let (http, key) = (self.http.clone(), self.api_key.clone());
        Ok(DockerClient::behind(base_url, http, key, self.timeout))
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

    /// Returns the version of the server via `GET /api/system/status`.
    pub async fn system_status(&self) -> Result<PortainerStatus, ConnectorError> {
        let target = join_url(&self.base_url, "api/system/status")?;
        let key = Some(&self.api_key);
        let body = execute_request(&self.http, Method::GET, &target, key, self.timeout).await?;
        Ok(serde_json::from_slice(&body)?)
    }

    /// Lists environments via `GET /api/endpoints`.
    pub async fn list_endpoints(&self) -> Result<Vec<PortainerEndpoint>, ConnectorError> {
        let target = join_url(&self.base_url, "api/endpoints")?;
        let body = execute_request(
            &self.http,
            Method::GET,
            &target,
            Some(&self.api_key),
            self.timeout,
        )
        .await?;
        decode_list(&body)
    }

    /// Lists stacks via `GET /api/stacks`.
    pub async fn list_stacks(&self) -> Result<Vec<PortainerStack>, ConnectorError> {
        let target = join_url(&self.base_url, "api/stacks")?;
        let body = execute_request(
            &self.http,
            Method::GET,
            &target,
            Some(&self.api_key),
            self.timeout,
        )
        .await?;
        decode_list(&body)
    }

    /// Starts a stack via `POST /api/stacks/{id}/start?endpointId={endpoint_id}`.
    pub async fn start_stack(&self, id: i64, endpoint_id: i64) -> Result<(), ConnectorError> {
        self.stack_action(id, endpoint_id, "start").await
    }

    /// Stops a stack via `POST /api/stacks/{id}/stop?endpointId={endpoint_id}`.
    pub async fn stop_stack(&self, id: i64, endpoint_id: i64) -> Result<(), ConnectorError> {
        self.stack_action(id, endpoint_id, "stop").await
    }

    /// Inspects a single stack via `GET /api/stacks/{id}` without returning stack `Env` values.
    pub async fn inspect_stack(&self, id: i64) -> Result<PortainerStack, ConnectorError> {
        let stack_id = validate_positive_id("stack id", id)?;
        let target = join_url(&self.base_url, &format!("api/stacks/{stack_id}"))?;
        let body = execute_request(
            &self.http,
            Method::GET,
            &target,
            Some(&self.api_key),
            self.timeout,
        )
        .await?;
        Ok(serde_json::from_slice(&body)?)
    }

    async fn stack_action(
        &self,
        id: i64,
        endpoint_id: i64,
        action: &str,
    ) -> Result<(), ConnectorError> {
        let stack_id = validate_positive_id("stack id", id)?;
        let ep_id = validate_positive_id("endpoint id", endpoint_id)?;
        let path = format!("api/stacks/{stack_id}/{action}?endpointId={ep_id}");
        let target = join_url(&self.base_url, &path)?;
        execute_request(
            &self.http,
            Method::POST,
            &target,
            Some(&self.api_key),
            self.timeout,
        )
        .await?;
        Ok(())
    }
}
