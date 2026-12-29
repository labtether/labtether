//! Post-quantum HTTPS/WSS connectors for TrueNAS (JSON-RPC 2.0 WebSocket and
//! REST API v2.0), Proxmox Backup Server, and Unraid (GraphQL).

pub mod models;
pub mod pbs;
pub mod truenas;
mod truenas_ws;
pub mod unraid;
pub mod unraid_models;

use std::fmt;
use std::time::Duration;

use http::header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE, HeaderName, HeaderValue};
use http::{Method, Request, StatusCode};
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper_rustls::{HttpsConnector, HttpsConnectorBuilder};
use hyper_util::client::legacy::Client;
use hyper_util::client::legacy::connect::HttpConnector;
use hyper_util::rt::TokioExecutor;
use labtether_pq_crypto::{native_root_cert_store, pq_client_config, root_cert_store_from_pem};
use rustls::{ClientConfig, RootCertStore};
use serde::Serialize;
use serde::de::DeserializeOwned;
use thiserror::Error;
use url::Url;

pub use models::{
    PbsBackupGroup, PbsDatastore, PbsDatastoreGcStatus, PbsDatastoreStatus, PbsDatastoreUsage,
    PbsTask, PbsVersion, TrueNasAlert, TrueNasDataset, TrueNasPool, TrueNasPoolScan, TrueNasShare,
    TrueNasShareKind, TrueNasSnapshot, TrueNasSystemInfo,
};
pub use pbs::{PbsClient, validate_datastore_name};
pub use truenas::TrueNasClient;
pub use unraid::{UnraidClient, validate_unraid_id};
pub use unraid_models::{
    UnraidArrayCapacity, UnraidArrayDisk, UnraidContainer, UnraidContainerAction,
    UnraidContainerPort, UnraidPhysicalDisk, UnraidSnapshot, UnraidVm, UnraidVmAction,
};

/// Default per-request timeout for storage connector HTTP calls.
pub(crate) const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);

/// Maximum response body accepted from a storage endpoint (16 MiB).
pub(crate) const MAX_RESPONSE_BYTES: usize = 16 * 1024 * 1024;

/// Maximum length of an HTTP error body included in [`StorageError::HttpStatus`].
pub(crate) const MAX_ERROR_MESSAGE_CHARS: usize = 512;

/// Errors returned by TrueNAS and Proxmox Backup Server connector operations.
#[derive(Debug, Error)]
pub enum StorageError {
    #[error("invalid endpoint url: {0}")]
    InvalidUrl(String),
    #[error("invalid input: {0}")]
    InvalidInput(String),
    #[error("invalid CA certificate PEM: {0}")]
    InvalidCaPem(String),
    #[error("transport failure: {0}")]
    Transport(String),
    #[error("request timed out")]
    Timeout,
    #[error("authentication failed")]
    Unauthorized,
    #[error("storage endpoint returned status {status}: {message}")]
    HttpStatus { status: u16, message: String },
    #[error("response exceeded size limit")]
    ResponseTooLarge,
    #[error("empty response payload")]
    EmptyResponse,
    #[error("invalid json payload: {0}")]
    Decode(#[from] serde_json::Error),
}

#[derive(Clone)]
pub(crate) struct HttpTransport {
    base_url: Url,
    http: Client<HttpsConnector<HttpConnector>, Full<Bytes>>,
    timeout: Duration,
}

impl fmt::Debug for HttpTransport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HttpTransport")
            .field("base_url", &self.base_url.as_str())
            .field("timeout", &self.timeout)
            .finish()
    }
}

impl HttpTransport {
    pub(crate) fn with_root_certs(
        base_url: &str,
        api_suffix: &str,
        roots: RootCertStore,
        strict_pq: bool,
    ) -> Result<Self, StorageError> {
        let tls_config = pq_client_config(roots, strict_pq)
            .map_err(|err| StorageError::Transport(err.to_string()))?;
        Self::with_tls_config(base_url, api_suffix, tls_config)
    }

    pub(crate) fn with_tls_config(
        base_url: &str,
        api_suffix: &str,
        tls_config: ClientConfig,
    ) -> Result<Self, StorageError> {
        let parsed = parse_base_url(base_url, api_suffix)?;
        let connector = HttpsConnectorBuilder::new()
            .with_tls_config(tls_config)
            .https_or_http()
            .enable_http1()
            .build();
        let http = Client::builder(TokioExecutor::new()).build(connector);
        Ok(Self {
            base_url: parsed,
            http,
            timeout: DEFAULT_TIMEOUT,
        })
    }

    pub(crate) fn base_url(&self) -> &Url {
        &self.base_url
    }

    pub(crate) fn set_timeout(&mut self, timeout: Duration) {
        if !timeout.is_zero() {
            self.timeout = timeout;
        }
    }

    pub(crate) async fn send_json<Req: Serialize, Resp: DeserializeOwned>(
        &self,
        method: Method,
        path: &str,
        auth_header: &str,
        body: Option<&Req>,
    ) -> Result<Resp, StorageError> {
        self.send_json_with_header(method, path, AUTHORIZATION, auth_header, body)
            .await
    }

    pub(crate) async fn send_json_with_header<Req: Serialize, Resp: DeserializeOwned>(
        &self,
        method: Method,
        path: &str,
        header_name: HeaderName,
        header_value: &str,
        body: Option<&Req>,
    ) -> Result<Resp, StorageError> {
        let target = self
            .base_url
            .join(path)
            .map_err(|err| StorageError::InvalidUrl(err.to_string()))?;
        let mut auth_value = HeaderValue::from_str(header_value).map_err(|_| {
            StorageError::InvalidInput(
                "authorization credential contains invalid header characters".to_owned(),
            )
        })?;
        auth_value.set_sensitive(true);
        let payload = match body {
            Some(value) => Bytes::from(serde_json::to_vec(value)?),
            None => Bytes::new(),
        };

        let mut builder = Request::builder()
            .method(method)
            .uri(target.as_str())
            .header(ACCEPT, "application/json")
            .header(header_name, auth_value);
        if !payload.is_empty() {
            builder = builder.header(CONTENT_TYPE, "application/json");
        }
        let req = builder
            .body(Full::new(payload))
            .map_err(|err| StorageError::Transport(err.to_string()))?;

        let collected = tokio::time::timeout(self.timeout, self.execute_and_read(req))
            .await
            .map_err(|_| StorageError::Timeout)??;

        Ok(serde_json::from_slice(&collected)?)
    }

    async fn execute_and_read(&self, req: Request<Full<Bytes>>) -> Result<Vec<u8>, StorageError> {
        let resp = self
            .http
            .request(req)
            .await
            .map_err(|err| StorageError::Transport(err.to_string()))?;
        let status = resp.status();
        let mut body = resp.into_body();
        let mut buf = Vec::new();

        while let Some(frame_result) = body.frame().await {
            let frame = frame_result.map_err(|err| StorageError::Transport(err.to_string()))?;
            if let Ok(data) = frame.into_data() {
                if data.len() > MAX_RESPONSE_BYTES.saturating_sub(buf.len()) {
                    return Err(StorageError::ResponseTooLarge);
                }
                buf.extend_from_slice(&data);
            }
        }

        if status == StatusCode::UNAUTHORIZED || status == StatusCode::FORBIDDEN {
            return Err(StorageError::Unauthorized);
        }
        if !status.is_success() {
            return Err(StorageError::HttpStatus {
                status: status.as_u16(),
                message: truncate_error_body(&buf),
            });
        }
        Ok(buf)
    }
}

pub(crate) fn load_root_cert_store(ca_pem: Option<&str>) -> Result<RootCertStore, StorageError> {
    match ca_pem {
        Some(pem) => {
            let trimmed = pem.trim();
            if trimmed.is_empty() {
                return Err(StorageError::InvalidCaPem(
                    "CA certificate PEM must not be empty".to_owned(),
                ));
            }
            root_cert_store_from_pem(trimmed.as_bytes())
                .map_err(|err| StorageError::InvalidCaPem(err.to_string()))
        }
        None => Ok(native_root_cert_store().unwrap_or_else(|_| RootCertStore::empty())),
    }
}

pub(crate) fn validate_credential(
    value: &str,
    label: &str,
    allow_colon: bool,
) -> Result<String, StorageError> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err(StorageError::InvalidInput(format!(
            "{label} must not be empty"
        )));
    }
    if !allow_colon && trimmed.contains(':') {
        return Err(StorageError::InvalidInput(format!(
            "{label} must not contain ':'"
        )));
    }
    if !trimmed.bytes().all(|b| (0x21..=0x7e).contains(&b)) {
        return Err(StorageError::InvalidInput(format!(
            "{label} contains unsupported characters"
        )));
    }
    Ok(trimmed.to_owned())
}

pub(crate) fn parse_base_url(base_url: &str, api_suffix: &str) -> Result<Url, StorageError> {
    let trimmed = base_url.trim();
    if trimmed.starts_with("http:///") || trimmed.starts_with("https:///") {
        return Err(StorageError::InvalidUrl(
            "endpoint url is missing a host".to_owned(),
        ));
    }
    let mut parsed =
        Url::parse(trimmed).map_err(|err| StorageError::InvalidUrl(err.to_string()))?;
    if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
        return Err(StorageError::InvalidUrl(
            "endpoint url must use http or https with a host".to_owned(),
        ));
    }
    parsed.set_query(None);
    parsed.set_fragment(None);
    let trimmed_path = parsed.path().trim_end_matches('/');
    let without_suffix = trimmed_path
        .strip_suffix(api_suffix)
        .unwrap_or(trimmed_path)
        .trim_end_matches('/');
    let normalized_path = if without_suffix.is_empty() {
        "/".to_owned()
    } else {
        format!("{without_suffix}/")
    };
    parsed.set_path(&normalized_path);
    Ok(parsed)
}

fn truncate_error_body(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    let trimmed = text.trim();
    if trimmed.chars().count() <= MAX_ERROR_MESSAGE_CHARS {
        return trimmed.to_owned();
    }
    let mut out: String = trimmed.chars().take(MAX_ERROR_MESSAGE_CHARS).collect();
    out.push_str("...");
    out
}

#[cfg(test)]
mod tests {
    use super::{StorageError, load_root_cert_store, parse_base_url};

    /// Risk: accepting non-HTTP schemes, hostless URLs, or malformed CA PEM lets
    /// callers build broken connector endpoints or silently fall back to other roots.
    #[test]
    fn validates_urls_and_custom_ca_pem() {
        assert!(matches!(
            parse_base_url("file:///etc/passwd", "/api/v2.0"),
            Err(StorageError::InvalidUrl(_))
        ));
        assert!(matches!(
            parse_base_url("http:///pool", "/api/v2.0"),
            Err(StorageError::InvalidUrl(_))
        ));
        let normalized = parse_base_url("https://nas01.example/api/v2.0/", "/api/v2.0")
            .expect("valid TrueNAS URL");
        assert_eq!(normalized.as_str(), "https://nas01.example/");
        let proxied = parse_base_url("https://pbs01.example:8007/proxy/api2/json", "/api2/json")
            .expect("valid proxied PBS URL");
        assert_eq!(proxied.as_str(), "https://pbs01.example:8007/proxy/");
        assert!(matches!(
            load_root_cert_store(Some("not-a-pem")),
            Err(StorageError::InvalidCaPem(_))
        ));
        assert!(matches!(
            load_root_cert_store(Some("   ")),
            Err(StorageError::InvalidCaPem(_))
        ));
    }
}
