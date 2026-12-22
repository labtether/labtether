//! How a program sends requests: its own post-quantum TLS.

use http::{Request, Response};
use http_body_util::{BodyExt, Full};
use hyper::body::{Bytes, Incoming};
use hyper_rustls::{HttpsConnector, HttpsConnectorBuilder};
use hyper_util::client::legacy::connect::HttpConnector;
use hyper_util::client::legacy::{Client, Error};
use hyper_util::rt::TokioExecutor;
use labtether_pq_crypto::{
    native_root_cert_store, pq_client_config, pq_client_config_with_spki_pin,
};
use rustls::RootCertStore;

use crate::{ClientError, HubClient, checked_base_url};

/// The connections to one Hub.
#[derive(Debug, Clone)]
pub(crate) struct Transport(Client<HttpsConnector<HttpConnector>, Full<Bytes>>);

impl Transport {
    fn new(tls_config: rustls::ClientConfig) -> Self {
        let connector = HttpsConnectorBuilder::new()
            .with_tls_config(tls_config)
            .https_or_http()
            .enable_http1()
            .build();
        Self(Client::builder(TokioExecutor::new()).build(connector))
    }

    /// Sends `request` and reads at most `max_response_bytes` of the answer.
    pub(crate) async fn send(
        &self,
        request: Request<Vec<u8>>,
        max_response_bytes: usize,
    ) -> Result<Response<Vec<u8>>, ClientError> {
        let answer = self
            .start(request)
            .await
            .map_err(|e| ClientError::Transport(e.to_string()))?;
        let (parts, body) = answer.into_parts();
        let body = read_body_bounded(body, max_response_bytes).await?;
        Ok(Response::from_parts(parts, body))
    }

    /// Keeps the error of the connection as it is.
    pub(crate) async fn start(
        &self,
        request: Request<Vec<u8>>,
    ) -> Result<Response<Incoming>, Error> {
        let request = request.map(|body| Full::new(Bytes::from(body)));
        self.0.request(request).await
    }
}

async fn read_body_bounded(
    mut body: Incoming,
    max_response_bytes: usize,
) -> Result<Vec<u8>, ClientError> {
    let mut buf = Vec::new();
    while let Some(frame_result) = body.frame().await {
        let frame = frame_result.map_err(|e| ClientError::Transport(e.to_string()))?;
        if let Ok(data) = frame.into_data() {
            let next_len = buf
                .len()
                .checked_add(data.len())
                .ok_or(ClientError::ResponseTooLarge)?;
            if next_len > max_response_bytes {
                return Err(ClientError::ResponseTooLarge);
            }
            buf.extend_from_slice(&data);
        }
    }
    Ok(buf)
}

impl HubClient {
    /// Creates a Hub client backed by post-quantum TLS 1.3 (`X25519MLKEM768` preferred)
    /// using the host operating system's root certificates.
    pub fn new(base_url: &str, token: Option<String>) -> Result<Self, ClientError> {
        Self::new_with_strict_pq(base_url, token, false)
    }

    /// Creates a Hub client using the host operating system's root certificates and optional
    /// strict post-quantum mode (rejects servers that cannot negotiate `X25519MLKEM768`).
    pub fn new_with_strict_pq(
        base_url: &str,
        token: Option<String>,
        strict_pq: bool,
    ) -> Result<Self, ClientError> {
        let roots = native_root_cert_store().unwrap_or_else(|_| RootCertStore::empty());
        Self::with_root_certs(base_url, token, roots, strict_pq)
    }

    /// Creates a Hub client with explicit trust anchors and optional strict post-quantum mode
    /// (rejects servers that cannot negotiate `X25519MLKEM768`).
    pub fn with_root_certs(
        base_url: &str,
        token: Option<String>,
        roots: RootCertStore,
        strict_pq: bool,
    ) -> Result<Self, ClientError> {
        let tls_config = pq_client_config(roots, strict_pq)
            .map_err(|e| ClientError::Transport(e.to_string()))?;
        Self::from_tls_config(base_url, token, tls_config)
    }

    /// Creates a Hub client pinned to a single SPKI SHA-256 digest and optional strict
    /// post-quantum mode (rejects servers that cannot negotiate `X25519MLKEM768`).
    pub fn with_spki_pin(
        base_url: &str,
        token: Option<String>,
        spki_sha256: [u8; 32],
        strict_pq: bool,
    ) -> Result<Self, ClientError> {
        let tls_config = pq_client_config_with_spki_pin(spki_sha256, strict_pq)
            .map_err(|e| ClientError::Transport(e.to_string()))?;
        Self::from_tls_config(base_url, token, tls_config)
    }

    fn from_tls_config(
        base_url: &str,
        token: Option<String>,
        tls_config: rustls::ClientConfig,
    ) -> Result<Self, ClientError> {
        Ok(Self {
            base_url: checked_base_url(base_url)?,
            token,
            http: Transport::new(tls_config),
        })
    }
}
