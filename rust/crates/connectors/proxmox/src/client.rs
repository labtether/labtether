//! Async Proxmox VE API client backed by post-quantum TLS 1.3 (`aws-lc-rs`).

use std::fmt;
use std::time::Duration;

use http::header::{ACCEPT, AUTHORIZATION, CONTENT_LENGTH, CONTENT_TYPE};
use http::{HeaderValue, Method, Request, StatusCode};
use http_body_util::{BodyExt, Full};
use hyper::body::{Bytes, Incoming};
use hyper_rustls::{HttpsConnector, HttpsConnectorBuilder};
use hyper_util::client::legacy::Client;
use hyper_util::client::legacy::connect::HttpConnector;
use hyper_util::rt::TokioExecutor;
use labtether_pq_crypto::{native_root_cert_store, pq_client_config, root_cert_store_from_pem};
use rustls::{ClientConfig, RootCertStore};
use serde::Deserialize;
use thiserror::Error;
use url::{Url, form_urlencoded};

use crate::models::{
    ClusterResource, GuestKind, PowerAction, ProxmoxGuest, ProxmoxNode, ProxmoxSnapshot,
    ProxmoxStorage, ProxmoxVersion, TaskStatus,
};

/// Maximum JSON response body accepted by [`ProxmoxClient`] (4 MiB).
pub const MAX_RESPONSE_BYTES: usize = 4 * 1024 * 1024;

/// Upper bound on a single Proxmox API request and response read.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// Connection settings for [`ProxmoxClient`].
#[derive(Clone, PartialEq, Eq)]
pub struct ProxmoxConfig {
    pub base_url: String,
    pub token_id: String,
    pub token_secret: String,
    pub ca_pem: Option<String>,
    pub strict_pq: bool,
}

impl fmt::Debug for ProxmoxConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProxmoxConfig")
            .field("base_url", &self.base_url)
            .field("token_id", &self.token_id)
            .field("token_secret", &"[REDACTED]")
            .field("ca_pem", &self.ca_pem.as_deref().map(|_| "[PROVIDED]"))
            .field("strict_pq", &self.strict_pq)
            .finish()
    }
}

/// Errors returned by [`ProxmoxClient`] configuration and API operations.
#[derive(Debug, Error)]
pub enum ProxmoxError {
    #[error("invalid proxmox url: {0}")]
    InvalidUrl(String),
    #[error("invalid proxmox credentials: {0}")]
    InvalidCredentials(&'static str),
    #[error("invalid {field}: {reason}")]
    InvalidSegment {
        field: &'static str,
        reason: &'static str,
    },
    #[error("tls configuration failed: {0}")]
    Tls(String),
    #[error("request timed out")]
    Timeout,
    #[error("transport failure: {0}")]
    Transport(String),
    #[error("authentication failed ({status}): {message}")]
    Unauthorized { status: u16, message: String },
    #[error("proxmox api returned {status}: {message}")]
    HttpStatus { status: u16, message: String },
    #[error("response exceeded {limit_bytes} byte limit")]
    ResponseTooLarge { limit_bytes: usize },
    #[error("invalid json payload: {0}")]
    Decode(#[from] serde_json::Error),
}

#[derive(Deserialize)]
struct DataEnvelope<T> {
    data: T,
}

/// Typed HTTP/HTTPS client for the Proxmox VE `/api2/json` interface.
#[derive(Clone)]
pub struct ProxmoxClient {
    base_url: Url,
    auth_header: HeaderValue,
    http: Client<HttpsConnector<HttpConnector>, Full<Bytes>>,
}

impl fmt::Debug for ProxmoxClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProxmoxClient")
            .field("base_url", &self.base_url.as_str())
            .field("auth_header", &"[REDACTED]")
            .finish()
    }
}

impl ProxmoxClient {
    /// Creates a new Proxmox VE client with post-quantum TLS 1.3 (`X25519MLKEM768`
    /// preferred, or enforced when `config.strict_pq` is `true`).
    pub fn new(config: ProxmoxConfig) -> Result<Self, ProxmoxError> {
        let base_url = parse_base_url(&config.base_url)?;
        let roots = match config
            .ca_pem
            .as_deref()
            .map(str::trim)
            .filter(|pem| !pem.is_empty())
        {
            Some(pem) => root_cert_store_from_pem(pem.as_bytes())
                .map_err(|err| ProxmoxError::Tls(err.to_string()))?,
            None => match native_root_cert_store() {
                Ok(store) => store,
                Err(err) if base_url.scheme() == "https" => {
                    return Err(ProxmoxError::Tls(err.to_string()));
                }
                Err(_) => RootCertStore::empty(),
            },
        };
        let tls_config = pq_client_config(roots, config.strict_pq)
            .map_err(|err| ProxmoxError::Tls(err.to_string()))?;
        Self::with_tls_config(
            &config.base_url,
            &config.token_id,
            &config.token_secret,
            tls_config,
        )
    }

    /// Creates a client that trusts what `tls_config` trusts.
    pub fn with_tls_config(
        base_url: &str,
        token_id: &str,
        token_secret: &str,
        tls_config: ClientConfig,
    ) -> Result<Self, ProxmoxError> {
        let base_url = parse_base_url(base_url)?;
        let auth_header = build_auth_header(token_id, token_secret)?;
        let connector = HttpsConnectorBuilder::new()
            .with_tls_config(tls_config)
            .https_or_http()
            .enable_http1()
            .build();
        let http = Client::builder(TokioExecutor::new()).build(connector);
        Ok(Self {
            base_url,
            auth_header,
            http,
        })
    }

    /// Returns the normalized Proxmox API base URL.
    pub fn base_url(&self) -> &Url {
        &self.base_url
    }

    /// Returns the version of the server (`GET /api2/json/version`).
    pub async fn version(&self) -> Result<ProxmoxVersion, ProxmoxError> {
        self.get_one("/api2/json/version").await
    }

    /// Lists every node, guest and storage of the cluster that the token may see
    /// (`GET /api2/json/cluster/resources`).
    pub async fn cluster_resources(&self) -> Result<Vec<ClusterResource>, ProxmoxError> {
        self.get_list("/api2/json/cluster/resources").await
    }

    /// Lists nodes in the Proxmox cluster (`GET /api2/json/nodes`).
    pub async fn list_nodes(&self) -> Result<Vec<ProxmoxNode>, ProxmoxError> {
        self.get_list("/api2/json/nodes").await
    }

    /// Lists QEMU virtual machines on `node`.
    pub async fn list_qemu_vms(&self, node: &str) -> Result<Vec<ProxmoxGuest>, ProxmoxError> {
        let node = validate_segment("node", node)?;
        self.get_list(&format!("/api2/json/nodes/{node}/qemu"))
            .await
    }

    /// Lists LXC containers on `node`.
    pub async fn list_lxc_containers(&self, node: &str) -> Result<Vec<ProxmoxGuest>, ProxmoxError> {
        let node = validate_segment("node", node)?;
        self.get_list(&format!("/api2/json/nodes/{node}/lxc")).await
    }

    /// Lists storage pools visible to `node`.
    pub async fn list_storage(&self, node: &str) -> Result<Vec<ProxmoxStorage>, ProxmoxError> {
        let node = validate_segment("node", node)?;
        self.get_list(&format!("/api2/json/nodes/{node}/storage"))
            .await
    }

    /// Runs a guest power transition (`start`, `stop`, `shutdown`, or `reboot`) and returns the task UPID.
    pub async fn vm_power(
        &self,
        node: &str,
        guest_kind: GuestKind,
        vmid: &str,
        action: PowerAction,
    ) -> Result<String, ProxmoxError> {
        let node = validate_segment("node", node)?;
        let vmid = validate_vmid(vmid)?;
        let path = format!(
            "/api2/json/nodes/{node}/{}/{vmid}/status/{}",
            guest_kind.as_path_segment(),
            action.as_path_segment(),
        );
        self.send_task(Method::POST, &path, None).await
    }

    /// How the task `upid` stands, from `GET /nodes/{node}/tasks/{upid}/status`.
    pub async fn task_status(&self, node: &str, upid: &str) -> Result<TaskStatus, ProxmoxError> {
        let node = validate_segment("node", node)?;
        let upid = validate_upid(upid)?;
        let path = format!("/api2/json/nodes/{node}/tasks/{upid}/status");
        self.get_one(&path).await
    }

    /// Lists snapshots for a QEMU VM or LXC container.
    pub async fn list_snapshots(
        &self,
        node: &str,
        guest_kind: GuestKind,
        vmid: &str,
    ) -> Result<Vec<ProxmoxSnapshot>, ProxmoxError> {
        let node = validate_segment("node", node)?;
        let vmid = validate_vmid(vmid)?;
        let path = format!(
            "/api2/json/nodes/{node}/{}/{vmid}/snapshot",
            guest_kind.as_path_segment(),
        );
        self.get_list(&path).await
    }

    /// Creates a snapshot for a QEMU VM or LXC container and returns the task UPID.
    pub async fn create_snapshot(
        &self,
        node: &str,
        guest_kind: GuestKind,
        vmid: &str,
        snapshot_name: &str,
        description: Option<&str>,
    ) -> Result<String, ProxmoxError> {
        let node = validate_segment("node", node)?;
        let vmid = validate_vmid(vmid)?;
        let snap = validate_segment("snapshot_name", snapshot_name)?;
        let path = format!(
            "/api2/json/nodes/{node}/{}/{vmid}/snapshot",
            guest_kind.as_path_segment(),
        );
        let mut form = form_urlencoded::Serializer::new(String::new());
        form.append_pair("snapname", snap);
        if let Some(desc) = description {
            form.append_pair("description", desc);
        }
        self.send_task(Method::POST, &path, Some(form.finish()))
            .await
    }

    /// Rolls a QEMU VM or LXC container back to `snapshot_name` and returns the task UPID.
    pub async fn rollback_snapshot(
        &self,
        node: &str,
        guest_kind: GuestKind,
        vmid: &str,
        snapshot_name: &str,
    ) -> Result<String, ProxmoxError> {
        let node = validate_segment("node", node)?;
        let vmid = validate_vmid(vmid)?;
        let snap = validate_segment("snapshot_name", snapshot_name)?;
        let path = format!(
            "/api2/json/nodes/{node}/{}/{vmid}/snapshot/{snap}/rollback",
            guest_kind.as_path_segment(),
        );
        self.send_task(Method::POST, &path, None).await
    }

    /// Deletes `snapshot_name` from a QEMU VM or LXC container and returns the task UPID.
    pub async fn delete_snapshot(
        &self,
        node: &str,
        guest_kind: GuestKind,
        vmid: &str,
        snapshot_name: &str,
    ) -> Result<String, ProxmoxError> {
        let node = validate_segment("node", node)?;
        let vmid = validate_vmid(vmid)?;
        let snap = validate_segment("snapshot_name", snapshot_name)?;
        let path = format!(
            "/api2/json/nodes/{node}/{}/{vmid}/snapshot/{snap}",
            guest_kind.as_path_segment(),
        );
        self.send_task(Method::DELETE, &path, None).await
    }

    async fn get_one<T: for<'de> Deserialize<'de>>(
        &self,
        api_path: &str,
    ) -> Result<T, ProxmoxError> {
        let bytes = self.send_raw(Method::GET, api_path, None).await?;
        let envelope: DataEnvelope<T> = serde_json::from_slice(&bytes)?;
        Ok(envelope.data)
    }

    async fn get_list<T: for<'de> Deserialize<'de>>(
        &self,
        api_path: &str,
    ) -> Result<Vec<T>, ProxmoxError> {
        let bytes = self.send_raw(Method::GET, api_path, None).await?;
        let envelope: DataEnvelope<Option<Vec<T>>> = serde_json::from_slice(&bytes)?;
        Ok(envelope.data.unwrap_or_default())
    }

    async fn send_task(
        &self,
        method: Method,
        api_path: &str,
        form_body: Option<String>,
    ) -> Result<String, ProxmoxError> {
        let bytes = self.send_raw(method, api_path, form_body).await?;
        let envelope: DataEnvelope<Option<String>> = serde_json::from_slice(&bytes)?;
        Ok(envelope
            .data
            .map(|upid| upid.trim().to_owned())
            .unwrap_or_default())
    }

    async fn send_raw(
        &self,
        method: Method,
        api_path: &str,
        form_body: Option<String>,
    ) -> Result<Vec<u8>, ProxmoxError> {
        let target = self.build_url(api_path);
        let mut builder = Request::builder()
            .method(method)
            .uri(target.as_str())
            .header(ACCEPT, "application/json")
            .header(AUTHORIZATION, self.auth_header.clone());
        let body = match form_body {
            Some(encoded) => {
                builder = builder.header(CONTENT_TYPE, "application/x-www-form-urlencoded");
                Bytes::from(encoded)
            }
            None => Bytes::new(),
        };
        let req = builder
            .body(Full::new(body))
            .map_err(|err| ProxmoxError::Transport(err.to_string()))?;

        let (status, payload) = tokio::time::timeout(REQUEST_TIMEOUT, async {
            let resp = self
                .http
                .request(req)
                .await
                .map_err(|err| ProxmoxError::Transport(err.to_string()))?;
            let status = resp.status();
            if let Some(len) = resp
                .headers()
                .get(CONTENT_LENGTH)
                .and_then(|value| value.to_str().ok())
                .and_then(|text| text.parse::<usize>().ok())
                && len > MAX_RESPONSE_BYTES
            {
                return Err(ProxmoxError::ResponseTooLarge {
                    limit_bytes: MAX_RESPONSE_BYTES,
                });
            }
            let payload = read_bounded_body(resp.into_body(), MAX_RESPONSE_BYTES).await?;
            Ok::<_, ProxmoxError>((status, payload))
        })
        .await
        .map_err(|_| ProxmoxError::Timeout)??;

        if status == StatusCode::UNAUTHORIZED || status == StatusCode::FORBIDDEN {
            return Err(ProxmoxError::Unauthorized {
                status: status.as_u16(),
                message: parse_error_message(&payload),
            });
        }
        if !status.is_success() {
            return Err(ProxmoxError::HttpStatus {
                status: status.as_u16(),
                message: parse_error_message(&payload),
            });
        }
        Ok(payload)
    }

    fn build_url(&self, api_path: &str) -> Url {
        let mut url = self.base_url.clone();
        let prefix = url.path().trim_end_matches('/');
        let path = format!("{prefix}{api_path}");
        url.set_path(&path);
        url
    }
}

fn parse_base_url(raw: &str) -> Result<Url, ProxmoxError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(ProxmoxError::InvalidUrl("base url is empty".to_owned()));
    }
    if trimmed.starts_with("http:///") || trimmed.starts_with("https:///") {
        return Err(ProxmoxError::InvalidUrl(
            "base url is missing a host".to_owned(),
        ));
    }
    let parsed = Url::parse(trimmed).map_err(|err| ProxmoxError::InvalidUrl(err.to_string()))?;
    if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
        return Err(ProxmoxError::InvalidUrl(
            "base url must use http or https with a host".to_owned(),
        ));
    }
    if parsed.query().is_some() || parsed.fragment().is_some() {
        return Err(ProxmoxError::InvalidUrl(
            "base url must not include a query string or fragment".to_owned(),
        ));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(ProxmoxError::InvalidUrl(
            "base url must not embed credentials".to_owned(),
        ));
    }
    Ok(parsed)
}

/// A task ID such as `UPID:pve01:0003B2F1:0A1B2C3D:65F0A1B2:qmstart:101:root@pam!hub:`.
fn validate_upid(upid: &str) -> Result<&str, ProxmoxError> {
    let is_plain = |b: u8| b.is_ascii_alphanumeric() || b":@!._-".contains(&b);
    if upid.starts_with("UPID:") && upid.len() <= 256 && upid.bytes().all(is_plain) {
        return Ok(upid);
    }
    Err(ProxmoxError::InvalidSegment {
        field: "upid",
        reason: "is not a task ID",
    })
}

fn build_auth_header(token_id: &str, token_secret: &str) -> Result<HeaderValue, ProxmoxError> {
    let id = token_id.trim();
    let secret = token_secret.trim();
    if id.is_empty() {
        return Err(ProxmoxError::InvalidCredentials(
            "token_id must not be empty",
        ));
    }
    if secret.is_empty() {
        return Err(ProxmoxError::InvalidCredentials(
            "token_secret must not be empty",
        ));
    }
    if id.chars().any(char::is_control) || secret.chars().any(char::is_control) {
        return Err(ProxmoxError::InvalidCredentials(
            "credentials must not contain control characters",
        ));
    }
    let raw = format!("PVEAPIToken={id}={secret}");
    let mut header = HeaderValue::from_str(&raw).map_err(|_| {
        ProxmoxError::InvalidCredentials("credentials contain invalid header bytes")
    })?;
    header.set_sensitive(true);
    Ok(header)
}

fn validate_segment<'a>(field: &'static str, value: &'a str) -> Result<&'a str, ProxmoxError> {
    if value.is_empty() {
        return Err(ProxmoxError::InvalidSegment {
            field,
            reason: "must not be empty",
        });
    }
    if value.chars().any(char::is_whitespace) {
        return Err(ProxmoxError::InvalidSegment {
            field,
            reason: "must not contain whitespace",
        });
    }
    if value.chars().any(char::is_control) {
        return Err(ProxmoxError::InvalidSegment {
            field,
            reason: "must not contain control characters",
        });
    }
    if value == "." || value.contains("..") {
        return Err(ProxmoxError::InvalidSegment {
            field,
            reason: "must not contain path traversal sequences",
        });
    }
    if value.contains(['/', '\\', '?', '#', '%']) {
        return Err(ProxmoxError::InvalidSegment {
            field,
            reason: "must not contain path or query delimiters",
        });
    }
    Ok(value)
}

fn validate_vmid(vmid: &str) -> Result<&str, ProxmoxError> {
    let checked = validate_segment("vmid", vmid)?;
    if !checked.bytes().all(|b| b.is_ascii_digit()) {
        return Err(ProxmoxError::InvalidSegment {
            field: "vmid",
            reason: "must contain only ASCII digits",
        });
    }
    Ok(checked)
}

async fn read_bounded_body(mut body: Incoming, limit: usize) -> Result<Vec<u8>, ProxmoxError> {
    let mut buf = Vec::new();
    while let Some(frame) = body.frame().await {
        let frame = frame.map_err(|err| ProxmoxError::Transport(err.to_string()))?;
        if let Ok(chunk) = frame.into_data() {
            if buf.len().saturating_add(chunk.len()) > limit {
                return Err(ProxmoxError::ResponseTooLarge { limit_bytes: limit });
            }
            buf.extend_from_slice(&chunk);
        }
    }
    Ok(buf)
}

fn parse_error_message(body: &[u8]) -> String {
    #[derive(Deserialize)]
    struct ErrorBody {
        #[serde(default)]
        message: Option<String>,
    }
    if let Some(message) = serde_json::from_slice::<ErrorBody>(body)
        .ok()
        .and_then(|parsed| parsed.message)
        .map(|m| m.trim().to_owned())
        .filter(|m| !m.is_empty())
    {
        return message;
    }
    String::from_utf8_lossy(body).trim().to_owned()
}
