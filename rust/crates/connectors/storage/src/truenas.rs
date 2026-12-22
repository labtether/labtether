//! Post-quantum HTTPS client for the TrueNAS REST API v2.0.

use std::fmt;
use std::time::Duration;

use http::Method;
use rustls::{ClientConfig, RootCertStore};
use serde::{Deserialize, Serialize};
use url::Url;

use crate::models::{
    TrueNasAlert, TrueNasDataset, TrueNasPool, TrueNasShare, TrueNasShareKind, TrueNasSnapshot,
    TrueNasSystemInfo,
};
use crate::{HttpTransport, StorageError, load_root_cert_store, validate_credential};

const TRUENAS_API_PREFIX: &str = "/api/v2.0";

/// HTTP client for TrueNAS REST API v2.0 authenticated with a Bearer API key.
#[derive(Clone)]
pub struct TrueNasClient {
    transport: HttpTransport,
    api_key: String,
}

impl fmt::Debug for TrueNasClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TrueNasClient")
            .field("transport", &self.transport)
            .field("api_key", &"[REDACTED]")
            .finish()
    }
}

impl TrueNasClient {
    /// Creates a TrueNAS client backed by post-quantum TLS 1.3 (`X25519MLKEM768`
    /// preferred) using the host operating system's root certificates.
    pub fn new(base_url: &str, api_key: impl Into<String>) -> Result<Self, StorageError> {
        Self::with_tls(base_url, api_key, None, false)
    }

    /// Creates a TrueNAS client with an optional custom CA PEM bundle and optional
    /// strict post-quantum key exchange enforcement (`X25519MLKEM768` only).
    pub fn with_tls(
        base_url: &str,
        api_key: impl Into<String>,
        ca_pem: Option<&str>,
        strict_pq: bool,
    ) -> Result<Self, StorageError> {
        let roots = load_root_cert_store(ca_pem)?;
        Self::with_root_certs(base_url, api_key, roots, strict_pq)
    }

    /// Creates a TrueNAS client with an explicit trust store and optional strict
    /// post-quantum key exchange enforcement (`X25519MLKEM768` only).
    pub fn with_root_certs(
        base_url: &str,
        api_key: impl Into<String>,
        roots: RootCertStore,
        strict_pq: bool,
    ) -> Result<Self, StorageError> {
        let api_key = api_key.into();
        let validated_key = validate_credential(&api_key, "TrueNAS API key", true)?;
        let transport =
            HttpTransport::with_root_certs(base_url, TRUENAS_API_PREFIX, roots, strict_pq)?;
        Ok(Self {
            transport,
            api_key: validated_key,
        })
    }

    /// Creates a client that trusts what `tls_config` trusts.
    pub fn with_tls_config(
        base_url: &str,
        api_key: &str,
        tls_config: ClientConfig,
    ) -> Result<Self, StorageError> {
        Ok(Self {
            api_key: validate_credential(api_key, "TrueNAS API key", true)?,
            transport: HttpTransport::with_tls_config(base_url, TRUENAS_API_PREFIX, tls_config)?,
        })
    }

    /// Overrides the per-request timeout when `timeout` is non-zero.
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.transport.set_timeout(timeout);
        self
    }

    /// Returns the normalized base URL without `/api/v2.0`.
    pub fn base_url(&self) -> &Url {
        self.transport.base_url()
    }

    /// Reads host and OS metadata from `GET /api/v2.0/system/info`.
    pub async fn system_info(&self) -> Result<TrueNasSystemInfo, StorageError> {
        self.get("api/v2.0/system/info").await
    }

    /// Lists storage pools from `GET /api/v2.0/pool`.
    pub async fn list_pools(&self) -> Result<Vec<TrueNasPool>, StorageError> {
        self.get("api/v2.0/pool").await
    }

    /// Lists datasets from `GET /api/v2.0/pool/dataset`.
    pub async fn list_datasets(&self) -> Result<Vec<TrueNasDataset>, StorageError> {
        self.get("api/v2.0/pool/dataset").await
    }

    /// Lists ZFS snapshots from `GET /api/v2.0/zfs/snapshot`.
    pub async fn list_snapshots(&self) -> Result<Vec<TrueNasSnapshot>, StorageError> {
        self.get("api/v2.0/zfs/snapshot").await
    }

    /// Lists SMB and NFS shares from `/api/v2.0/sharing/smb` and `/api/v2.0/sharing/nfs`.
    pub async fn list_shares(&self) -> Result<Vec<TrueNasShare>, StorageError> {
        let smb: Vec<RawSmbShare> = self.get("api/v2.0/sharing/smb").await?;
        let nfs: Vec<RawNfsShare> = self.get("api/v2.0/sharing/nfs").await?;

        let mut shares = Vec::with_capacity(smb.len() + nfs.len());
        for entry in smb {
            let name = entry
                .name
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| format!("smb-{}", entry.id));
            shares.push(TrueNasShare {
                id: entry.id,
                kind: TrueNasShareKind::Smb,
                name,
                path: entry.path,
                enabled: entry.enabled,
                comment: entry.comment,
            });
        }
        for entry in nfs {
            let path = entry
                .path
                .or_else(|| entry.paths.into_iter().next())
                .unwrap_or_default();
            let name = if path.trim().is_empty() {
                format!("nfs-{}", entry.id)
            } else {
                path.clone()
            };
            shares.push(TrueNasShare {
                id: entry.id,
                kind: TrueNasShareKind::Nfs,
                name,
                path,
                enabled: entry.enabled,
                comment: entry.comment,
            });
        }
        Ok(shares)
    }

    /// Lists active and dismissed alerts from `GET /api/v2.0/alert/list`.
    pub async fn list_alerts(&self) -> Result<Vec<TrueNasAlert>, StorageError> {
        self.get("api/v2.0/alert/list").await
    }

    /// Starts a manual scrub via `POST /api/v2.0/pool/id/{pool_id}/scrub`.
    ///
    /// The returned provider job ID confirms the request was accepted, not that
    /// the scrub finished. Requests are sent once and never retried automatically.
    pub async fn start_scrub(&self, pool_id: u64) -> Result<u64, StorageError> {
        if pool_id == 0 {
            return Err(StorageError::InvalidInput(
                "pool_id must be greater than zero".to_owned(),
            ));
        }
        let body = ScrubRequest { action: "START" };
        let path = format!("api/v2.0/pool/id/{pool_id}/scrub");
        let auth = self.auth_header();
        let job_id: u64 = self
            .transport
            .send_json(Method::POST, &path, &auth, Some(&body))
            .await?;
        if job_id == 0 {
            return Err(StorageError::Transport(
                "TrueNAS returned an invalid scrub job id (request was not retried)".to_owned(),
            ));
        }
        Ok(job_id)
    }

    async fn get<Resp: for<'de> Deserialize<'de>>(&self, path: &str) -> Result<Resp, StorageError> {
        let auth = self.auth_header();
        self.transport
            .send_json(Method::GET, path, &auth, Option::<&()>::None)
            .await
    }

    fn auth_header(&self) -> String {
        format!("Bearer {}", self.api_key)
    }
}

#[derive(Serialize)]
struct ScrubRequest<'a> {
    action: &'a str,
}

#[derive(Deserialize)]
struct RawSmbShare {
    #[serde(default)]
    id: u64,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    path: String,
    #[serde(default)]
    enabled: bool,
    #[serde(default)]
    comment: Option<String>,
}

#[derive(Deserialize)]
struct RawNfsShare {
    #[serde(default)]
    id: u64,
    #[serde(default)]
    path: Option<String>,
    #[serde(default)]
    paths: Vec<String>,
    #[serde(default)]
    enabled: bool,
    #[serde(default)]
    comment: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::TrueNasClient;

    /// Risk: leaking the TrueNAS Bearer API key in `Debug` logs exposes NAS credentials.
    #[test]
    fn debug_redacts_api_key() {
        let client = TrueNasClient::new("https://nas01.example", "super-secret-api-key")
            .expect("construct client");
        let rendered = format!("{client:?}");
        assert!(rendered.contains("[REDACTED]"));
        assert!(!rendered.contains("super-secret-api-key"));
    }
}
