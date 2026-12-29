//! Post-quantum HTTPS/WSS client for TrueNAS (JSON-RPC 2.0 WebSocket `/api/current`
//! on TrueNAS 25.04+/25.10+ with automatic fallback to REST API v2.0 on older releases).

use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};
use std::time::Duration;

use http::Method;
use labtether_pq_crypto::pq_client_config;
use rustls::{ClientConfig, RootCertStore};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use url::Url;

use crate::models::{
    TrueNasAlert, TrueNasDataset, TrueNasPool, TrueNasShare, TrueNasShareKind, TrueNasSnapshot,
    TrueNasSystemInfo,
};
use crate::truenas_ws::{
    JsonRpcSession, RpcCallError, WsOpenError, WsTransport, split_api_credential,
};
use crate::{
    DEFAULT_TIMEOUT, HttpTransport, StorageError, load_root_cert_store, validate_credential,
};

const TRUENAS_REST_PREFIX: &str = "/api/v2.0";
const TRUENAS_WS_SUFFIX: &str = "/api/current";

const MODE_AUTO: u8 = 0;
const MODE_WS: u8 = 1;
const MODE_REST: u8 = 2;

/// Client for TrueNAS authenticated with an API key (`<key>` or `<username>:<key>`).
///
/// Automatically negotiates TrueNAS's modern JSON-RPC 2.0 WebSocket API (`/api/current`)
/// and falls back to REST API v2.0 (`/api/v2.0`) when talking to older TrueNAS releases.
#[derive(Clone)]
pub struct TrueNasClient {
    transport: HttpTransport,
    ws: WsTransport,
    api_key: String,
    mode: Arc<AtomicU8>,
}

impl fmt::Debug for TrueNasClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TrueNasClient")
            .field("transport", &self.transport)
            .field("ws", &self.ws)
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
        let tls_config = pq_client_config(roots, strict_pq)
            .map_err(|err| StorageError::Transport(err.to_string()))?;
        Self::with_tls_config(base_url, &api_key, tls_config)
    }

    /// Creates a client that trusts what `tls_config` trusts.
    pub fn with_tls_config(
        base_url: &str,
        api_key: &str,
        tls_config: ClientConfig,
    ) -> Result<Self, StorageError> {
        let validated_key = validate_credential(api_key, "TrueNAS API key", true)?;
        let (normalized_url, initial_mode) = normalize_truenas_url(base_url)?;
        let tls_arc = Arc::new(tls_config.clone());
        let transport = HttpTransport::with_tls_config(
            normalized_url.as_str(),
            TRUENAS_REST_PREFIX,
            tls_config,
        )?;
        let ws = WsTransport::new(transport.base_url(), tls_arc, DEFAULT_TIMEOUT)?;
        Ok(Self {
            transport,
            ws,
            api_key: validated_key,
            mode: Arc::new(AtomicU8::new(initial_mode)),
        })
    }

    /// Overrides the per-request timeout when `timeout` is non-zero.
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.transport.set_timeout(timeout);
        self.ws.set_timeout(timeout);
        self
    }

    /// Returns the normalized base URL without `/api/v2.0` or `/api/current`.
    pub fn base_url(&self) -> &Url {
        self.transport.base_url()
    }

    /// Reads host and OS metadata (`system.info` / `GET /api/v2.0/system/info`).
    pub async fn system_info(&self) -> Result<TrueNasSystemInfo, StorageError> {
        self.query("system.info", json!([]), "api/v2.0/system/info")
            .await
    }

    /// Lists storage pools (`pool.query` / `GET /api/v2.0/pool`).
    pub async fn list_pools(&self) -> Result<Vec<TrueNasPool>, StorageError> {
        self.query("pool.query", json!([]), "api/v2.0/pool").await
    }

    /// Lists datasets (`pool.dataset.query` / `GET /api/v2.0/pool/dataset`).
    pub async fn list_datasets(&self) -> Result<Vec<TrueNasDataset>, StorageError> {
        self.query("pool.dataset.query", json!([]), "api/v2.0/pool/dataset")
            .await
    }

    /// Lists ZFS snapshots (`zfs.snapshot.query` / `GET /api/v2.0/zfs/snapshot`).
    pub async fn list_snapshots(&self) -> Result<Vec<TrueNasSnapshot>, StorageError> {
        self.query("zfs.snapshot.query", json!([]), "api/v2.0/zfs/snapshot")
            .await
    }

    /// Lists SMB and NFS shares (`sharing.{smb,nfs}.query` / `/api/v2.0/sharing/{smb,nfs}`).
    pub async fn list_shares(&self) -> Result<Vec<TrueNasShare>, StorageError> {
        let (smb, nfs) = match self.open_ws_if_enabled().await? {
            Some(mut session) => {
                let smb = session
                    .call::<Vec<RawSmbShare>>("sharing.smb.query", json!([]))
                    .await
                    .map_err(StorageError::from);
                let nfs = match smb {
                    Ok(_) => session
                        .call::<Vec<RawNfsShare>>("sharing.nfs.query", json!([]))
                        .await
                        .map_err(StorageError::from),
                    Err(err) => {
                        session.close().await;
                        return Err(err);
                    }
                };
                session.close().await;
                (smb?, nfs?)
            }
            None => {
                let smb: Vec<RawSmbShare> = self.rest_get("api/v2.0/sharing/smb").await?;
                let nfs: Vec<RawNfsShare> = self.rest_get("api/v2.0/sharing/nfs").await?;
                (smb, nfs)
            }
        };
        Ok(merge_shares(smb, nfs))
    }

    /// Lists active and dismissed alerts (`alert.list` / `GET /api/v2.0/alert/list`).
    pub async fn list_alerts(&self) -> Result<Vec<TrueNasAlert>, StorageError> {
        self.query("alert.list", json!([]), "api/v2.0/alert/list")
            .await
    }

    /// Starts a manual scrub (`pool.scrub.scrub` / `zpool.scrub.run` over JSON-RPC 2.0,
    /// or `POST /api/v2.0/pool/id/{pool_id}/scrub` on REST v2.0).
    ///
    /// The returned provider job ID confirms the request was accepted, not that
    /// the scrub finished. Requests are sent once and never retried automatically.
    pub async fn start_scrub(&self, pool_id: u64) -> Result<u64, StorageError> {
        if pool_id == 0 {
            return Err(StorageError::InvalidInput(
                "pool_id must be greater than zero".to_owned(),
            ));
        }
        let job_id = match self.open_ws_if_enabled().await? {
            Some(mut session) => {
                let res = scrub_over_ws(&mut session, pool_id).await;
                session.close().await;
                res?
            }
            None => {
                let body = ScrubRequest { action: "START" };
                let path = format!("api/v2.0/pool/id/{pool_id}/scrub");
                let auth = self.rest_auth_header();
                self.transport
                    .send_json(Method::POST, &path, &auth, Some(&body))
                    .await?
            }
        };
        if job_id == 0 {
            return Err(StorageError::Transport(
                "TrueNAS returned an invalid scrub job id (request was not retried)".to_owned(),
            ));
        }
        Ok(job_id)
    }

    async fn query<Resp: DeserializeOwned>(
        &self,
        rpc_method: &str,
        rpc_params: Value,
        rest_path: &str,
    ) -> Result<Resp, StorageError> {
        match self.open_ws_if_enabled().await? {
            Some(mut session) => {
                let res = session
                    .call::<Resp>(rpc_method, rpc_params)
                    .await
                    .map_err(StorageError::from);
                session.close().await;
                res
            }
            None => self.rest_get(rest_path).await,
        }
    }

    /// Opens an authenticated WebSocket session when in `Auto` or `Ws` mode.
    ///
    /// Returns `Ok(None)` when the server is known (or just detected) to be REST-only.
    async fn open_ws_if_enabled(&self) -> Result<Option<JsonRpcSession>, StorageError> {
        let current = self.mode.load(Ordering::Acquire);
        if current == MODE_REST {
            return Ok(None);
        }
        match self.ws.connect_and_auth(&self.api_key).await {
            Ok(session) => {
                if current == MODE_AUTO {
                    self.mode.store(MODE_WS, Ordering::Release);
                }
                Ok(Some(session))
            }
            Err(WsOpenError::EndpointUnavailable) if current == MODE_AUTO => {
                self.mode.store(MODE_REST, Ordering::Release);
                Ok(None)
            }
            Err(WsOpenError::EndpointUnavailable) => Err(StorageError::Transport(
                "TrueNAS WebSocket endpoint /api/current is unavailable".to_owned(),
            )),
            Err(WsOpenError::Error(err)) => Err(err),
        }
    }

    async fn rest_get<Resp: DeserializeOwned>(&self, path: &str) -> Result<Resp, StorageError> {
        let auth = self.rest_auth_header();
        self.transport
            .send_json(Method::GET, path, &auth, Option::<&()>::None)
            .await
    }

    fn rest_auth_header(&self) -> String {
        let (_, key) = split_api_credential(&self.api_key);
        format!("Bearer {key}")
    }
}

async fn scrub_over_ws(session: &mut JsonRpcSession, pool_id: u64) -> Result<u64, StorageError> {
    let pools: Vec<TrueNasPool> = session
        .call("pool.query", json!([]))
        .await
        .map_err(StorageError::from)?;
    let pool_name = pools
        .into_iter()
        .find(|pool| pool.id == pool_id)
        .map(|pool| pool.name)
        .ok_or_else(|| {
            StorageError::InvalidInput(format!("TrueNAS pool id {pool_id} not found"))
        })?;

    match session
        .call::<u64>("pool.scrub.scrub", json!([&pool_name, "START"]))
        .await
    {
        Ok(job_id) => Ok(job_id),
        Err(RpcCallError::MethodNotFound(_)) => session
            .call::<u64>("zpool.scrub.run", json!([&pool_name, "START"]))
            .await
            .map_err(StorageError::from),
        Err(RpcCallError::Other(err)) => Err(err),
    }
}

fn normalize_truenas_url(raw: &str) -> Result<(Url, u8), StorageError> {
    let trimmed = raw.trim();
    if trimmed.starts_with("http:///")
        || trimmed.starts_with("https:///")
        || trimmed.starts_with("ws:///")
        || trimmed.starts_with("wss:///")
    {
        return Err(StorageError::InvalidUrl(
            "endpoint url is missing a host".to_owned(),
        ));
    }
    let mut parsed =
        Url::parse(trimmed).map_err(|err| StorageError::InvalidUrl(err.to_string()))?;
    if parsed.host_str().is_none() {
        return Err(StorageError::InvalidUrl(
            "endpoint url must include a host".to_owned(),
        ));
    }
    let mut explicit_ws = false;
    match parsed.scheme() {
        "http" | "https" => {}
        "ws" => {
            explicit_ws = true;
            parsed
                .set_scheme("http")
                .map_err(|()| StorageError::InvalidUrl("invalid ws url".to_owned()))?;
        }
        "wss" => {
            explicit_ws = true;
            parsed
                .set_scheme("https")
                .map_err(|()| StorageError::InvalidUrl("invalid wss url".to_owned()))?;
        }
        _ => {
            return Err(StorageError::InvalidUrl(
                "endpoint url must use http, https, ws, or wss with a host".to_owned(),
            ));
        }
    }
    parsed.set_query(None);
    parsed.set_fragment(None);
    let path = parsed.path().trim_end_matches('/');
    let stripped = if let Some(prefix) = path.strip_suffix(TRUENAS_WS_SUFFIX) {
        explicit_ws = true;
        prefix
    } else if let Some(prefix) = path.strip_suffix(TRUENAS_REST_PREFIX) {
        prefix
    } else {
        path
    }
    .trim_end_matches('/');
    let normalized_path = if stripped.is_empty() {
        "/".to_owned()
    } else {
        format!("{stripped}/")
    };
    parsed.set_path(&normalized_path);
    Ok((parsed, if explicit_ws { MODE_WS } else { MODE_AUTO }))
}

fn merge_shares(smb: Vec<RawSmbShare>, nfs: Vec<RawNfsShare>) -> Vec<TrueNasShare> {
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
    shares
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
    use super::{MODE_AUTO, MODE_WS, TrueNasClient, normalize_truenas_url};
    use crate::truenas_ws::split_api_credential;

    /// Risk: leaking the TrueNAS Bearer or `username:api_key` credential in `Debug` logs
    /// exposes NAS credentials.
    #[test]
    fn debug_redacts_api_key() {
        for secret in ["super-secret-api-key", "truenas_admin:1-secret-token"] {
            let client =
                TrueNasClient::new("https://nas01.example", secret).expect("construct client");
            let rendered = format!("{client:?}");
            assert!(rendered.contains("[REDACTED]"));
            assert!(!rendered.contains(secret));
            assert!(!rendered.contains("secret"));
        }
    }

    /// Risk: stripping `/api/current`, `/api/v2.0`, or `wss://` incorrectly would break
    /// WebSocket URL derivation or reverse-proxy subpaths.
    #[test]
    fn normalizes_rest_ws_and_proxied_urls() {
        let (url, mode) = normalize_truenas_url("https://nas01.example/api/v2.0/").unwrap();
        assert_eq!(url.as_str(), "https://nas01.example/");
        assert_eq!(mode, MODE_AUTO);

        let (url, mode) =
            normalize_truenas_url("wss://nas01.example:444/truenas/api/current").unwrap();
        assert_eq!(url.as_str(), "https://nas01.example:444/truenas/");
        assert_eq!(mode, MODE_WS);

        assert_eq!(split_api_credential("1-abc123"), (None, "1-abc123"));
        assert_eq!(
            split_api_credential("truenas_admin:1-abc123"),
            (Some("truenas_admin"), "1-abc123")
        );
        assert_eq!(split_api_credential(":1-abc123"), (None, ":1-abc123"));
    }
}
