//! Post-quantum HTTPS client for Proxmox Backup Server.

use std::fmt;
use std::time::Duration;

use http::Method;
use rustls::{ClientConfig, RootCertStore};
use serde::Deserialize;
use url::Url;

use crate::models::{
    PbsBackupGroup, PbsDatastore, PbsDatastoreStatus, PbsDatastoreUsage, PbsTask, PbsVersion,
};
use crate::{HttpTransport, StorageError, load_root_cert_store, validate_credential};

const PBS_API_PREFIX: &str = "/api2/json";

/// HTTP client for Proxmox Backup Server authenticated with `PBSAPIToken`.
#[derive(Clone)]
pub struct PbsClient {
    transport: HttpTransport,
    token_id: String,
    token_secret: String,
}

impl fmt::Debug for PbsClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PbsClient")
            .field("transport", &self.transport)
            .field("token_id", &"[REDACTED]")
            .field("token_secret", &"[REDACTED]")
            .finish()
    }
}

impl PbsClient {
    /// Creates a PBS client backed by post-quantum TLS 1.3 (`X25519MLKEM768`
    /// preferred) using the host operating system's root certificates.
    pub fn new(
        base_url: &str,
        token_id: impl Into<String>,
        token_secret: impl Into<String>,
    ) -> Result<Self, StorageError> {
        Self::with_tls(base_url, token_id, token_secret, None, false)
    }

    /// Creates a PBS client with an optional custom CA PEM bundle and optional
    /// strict post-quantum key exchange enforcement (`X25519MLKEM768` only).
    pub fn with_tls(
        base_url: &str,
        token_id: impl Into<String>,
        token_secret: impl Into<String>,
        ca_pem: Option<&str>,
        strict_pq: bool,
    ) -> Result<Self, StorageError> {
        let roots = load_root_cert_store(ca_pem)?;
        Self::with_root_certs(base_url, token_id, token_secret, roots, strict_pq)
    }

    /// Creates a PBS client with an explicit trust store and optional strict
    /// post-quantum key exchange enforcement (`X25519MLKEM768` only).
    pub fn with_root_certs(
        base_url: &str,
        token_id: impl Into<String>,
        token_secret: impl Into<String>,
        roots: RootCertStore,
        strict_pq: bool,
    ) -> Result<Self, StorageError> {
        let token_id = token_id.into();
        let token_secret = token_secret.into();
        let validated_id = validate_credential(&token_id, "PBS token ID", false)?;
        let validated_secret = validate_credential(&token_secret, "PBS token secret", true)?;
        let transport = HttpTransport::with_root_certs(base_url, PBS_API_PREFIX, roots, strict_pq)?;
        Ok(Self {
            transport,
            token_id: validated_id,
            token_secret: validated_secret,
        })
    }

    /// Creates a client that trusts what `tls_config` trusts.
    pub fn with_tls_config(
        base_url: &str,
        token_id: &str,
        token_secret: &str,
        tls_config: ClientConfig,
    ) -> Result<Self, StorageError> {
        Ok(Self {
            token_id: validate_credential(token_id, "PBS token ID", false)?,
            token_secret: validate_credential(token_secret, "PBS token secret", true)?,
            transport: HttpTransport::with_tls_config(base_url, PBS_API_PREFIX, tls_config)?,
        })
    }

    /// Overrides the per-request timeout when `timeout` is non-zero.
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.transport.set_timeout(timeout);
        self
    }

    /// Returns the normalized base URL without `/api2/json`.
    pub fn base_url(&self) -> &Url {
        self.transport.base_url()
    }

    /// Returns the version of the server.
    pub async fn version(&self) -> Result<PbsVersion, StorageError> {
        let envelope: PbsEnvelope<PbsVersion> = self.get("api2/json/version").await?;
        envelope.data.ok_or(StorageError::EmptyResponse)
    }

    /// Lists how full every datastore is that the token may see.
    pub async fn datastore_usage(&self) -> Result<Vec<PbsDatastoreUsage>, StorageError> {
        let path = "api2/json/status/datastore-usage";
        let envelope: PbsEnvelope<Vec<PbsDatastoreUsage>> = self.get(path).await?;
        Ok(envelope.data.unwrap_or_default())
    }

    /// Lists datastores from `GET /api2/json/admin/datastore`.
    pub async fn list_datastores(&self) -> Result<Vec<PbsDatastore>, StorageError> {
        let envelope: PbsEnvelope<Vec<PbsDatastore>> =
            self.get("api2/json/admin/datastore").await?;
        Ok(envelope.data.unwrap_or_default())
    }

    /// Reads datastore usage and status from `GET /api2/json/admin/datastore/{store}/status`.
    pub async fn datastore_status(&self, store: &str) -> Result<PbsDatastoreStatus, StorageError> {
        let store = validate_datastore_name(store)?;
        let path = format!("api2/json/admin/datastore/{store}/status");
        let envelope: PbsEnvelope<PbsDatastoreStatus> = self.get(&path).await?;
        let mut status = envelope.data.ok_or(StorageError::EmptyResponse)?;
        if status.store.is_empty() {
            status.store = store.to_owned();
        }
        Ok(status)
    }

    /// Lists root-namespace backup groups from `GET /api2/json/admin/datastore/{store}/groups`.
    pub async fn list_backup_groups(
        &self,
        store: &str,
    ) -> Result<Vec<PbsBackupGroup>, StorageError> {
        let store = validate_datastore_name(store)?;
        let path = format!("api2/json/admin/datastore/{store}/groups");
        let envelope: PbsEnvelope<Vec<PbsBackupGroup>> = self.get(&path).await?;
        Ok(envelope.data.unwrap_or_default())
    }

    /// Lists node tasks from `GET /api2/json/nodes/localhost/tasks`.
    pub async fn list_tasks(&self) -> Result<Vec<PbsTask>, StorageError> {
        let envelope: PbsEnvelope<Vec<PbsTask>> =
            self.get("api2/json/nodes/localhost/tasks").await?;
        Ok(envelope.data.unwrap_or_default())
    }

    async fn get<Resp: for<'de> Deserialize<'de>>(&self, path: &str) -> Result<Resp, StorageError> {
        let auth = format!("PBSAPIToken={}:{}", self.token_id, self.token_secret);
        self.transport
            .send_json(Method::GET, path, &auth, Option::<&()>::None)
            .await
    }
}

/// Validates a PBS datastore identifier before interpolating it into a request path.
///
/// Rejects empty values, leading dots, `..`, `/`, `\`, whitespace, control
/// characters, and characters outside `[A-Za-z0-9._-]`.
pub fn validate_datastore_name(store: &str) -> Result<&str, StorageError> {
    if store.is_empty() {
        return Err(StorageError::InvalidInput(
            "datastore name must not be empty".to_owned(),
        ));
    }
    if store.starts_with('.') || store.contains("..") || store.contains('/') || store.contains('\\')
    {
        return Err(StorageError::InvalidInput(
            "datastore name contains forbidden path characters".to_owned(),
        ));
    }
    if !store
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    {
        return Err(StorageError::InvalidInput(
            "datastore name contains unsupported characters".to_owned(),
        ));
    }
    Ok(store)
}

#[derive(Deserialize)]
struct PbsEnvelope<T> {
    data: Option<T>,
}

#[cfg(test)]
mod tests {
    use super::{PbsClient, validate_datastore_name};
    use crate::StorageError;

    /// Risk: leaking PBS API token credentials in `Debug` logs exposes backup access.
    #[test]
    fn debug_redacts_token_credentials() {
        let client = PbsClient::new(
            "https://pbs01.example:8007",
            "reader@pbs!monitor",
            "super-secret-pbs-token",
        )
        .expect("construct client");
        let rendered = format!("{client:?}");
        assert!(rendered.contains("[REDACTED]"));
        assert!(!rendered.contains("reader@pbs!monitor"));
        assert!(!rendered.contains("super-secret-pbs-token"));
    }

    /// Risk: accepting `/`, `..`, or encoded separators in datastore names enables
    /// path traversal against the PBS admin API.
    #[test]
    fn datastore_validation_rejects_traversal() {
        assert_eq!(
            validate_datastore_name("backup_main-01.a").expect("valid store"),
            "backup_main-01.a"
        );
        for bad in [
            "",
            ".",
            "..",
            ".hidden",
            "a..b",
            "../etc",
            "store/nested",
            "store\\nested",
            "store%2fother",
            "store?verbose=1",
            "store name",
        ] {
            assert!(
                matches!(
                    validate_datastore_name(bad),
                    Err(StorageError::InvalidInput(_))
                ),
                "expected rejection for {bad:?}"
            );
        }
    }
}
