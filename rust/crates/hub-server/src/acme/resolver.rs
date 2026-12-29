//! Live-swappable `rustls` server certificate resolver and isolated HTTP-01 challenge server.

use std::collections::HashMap;
use std::fmt;
use std::net::IpAddr;
use std::sync::{Arc, PoisonError, RwLock};

use axum::Router;
use axum::extract::{Path, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use labtether_pq_crypto::certified_key_from_der;
use rustls::server::{ClientHello, ResolvesServerCert};
use rustls::sign::CertifiedKey;
use rustls_pki_types::{CertificateDer, PrivateKeyDer};
use tokio::net::TcpListener;
use tokio::sync::watch;
use tokio::task::JoinHandle;

/// Dynamically resolves the live ACME certificate for configured DNS hostnames while keeping
/// the local loopback fallback certificate active for `127.0.0.1` / `localhost` health checks.
pub struct HotCertResolver {
    acme_domains: Vec<String>,
    acme_cert: RwLock<Option<Arc<CertifiedKey>>>,
    fallback_cert: Arc<CertifiedKey>,
}

impl fmt::Debug for HotCertResolver {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HotCertResolver")
            .field("acme_domains", &self.acme_domains)
            .field("has_acme_cert", &self.has_acme_cert())
            .finish()
    }
}

impl HotCertResolver {
    /// Creates a resolver serving `fallback_cert` until an ACME certificate is loaded or issued.
    pub fn new(
        acme_domains: Vec<String>,
        fallback_certs: Vec<CertificateDer<'static>>,
        fallback_key: PrivateKeyDer<'static>,
        strict_pq: bool,
    ) -> Result<Self, String> {
        let fallback_cert = certified_key_from_der(fallback_certs, fallback_key, strict_pq)
            .map_err(|err| format!("invalid fallback TLS certificate: {err}"))?;
        let acme_domains = acme_domains
            .into_iter()
            .map(|d| d.to_ascii_lowercase())
            .collect();
        Ok(Self {
            acme_domains,
            acme_cert: RwLock::new(None),
            fallback_cert,
        })
    }

    /// Validates and atomically swaps in a new ACME certificate without interrupting live clients.
    pub fn swap_acme_cert(
        &self,
        certs: Vec<CertificateDer<'static>>,
        key: PrivateKeyDer<'static>,
        strict_pq: bool,
    ) -> Result<(), String> {
        let certified = certified_key_from_der(certs, key, strict_pq)
            .map_err(|err| format!("invalid ACME certificate or private key: {err}"))?;
        let mut guard = self
            .acme_cert
            .write()
            .unwrap_or_else(PoisonError::into_inner);
        *guard = Some(certified);
        Ok(())
    }

    /// Returns `true` once an ACME certificate is installed in memory.
    pub fn has_acme_cert(&self) -> bool {
        self.acme_cert
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .is_some()
    }

    fn current_acme(&self) -> Option<Arc<CertifiedKey>> {
        self.acme_cert
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn is_acme_domain(&self, sni: &str) -> bool {
        self.acme_domains
            .iter()
            .any(|domain| domain.eq_ignore_ascii_case(sni))
    }
}

impl ResolvesServerCert for HotCertResolver {
    fn resolve(&self, client_hello: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        let sni = client_hello.server_name();
        match sni {
            Some(name) if self.is_acme_domain(name) => self
                .current_acme()
                .or_else(|| Some(Arc::clone(&self.fallback_cert))),
            // Local healthcheck probes connect to 127.0.0.1 / ::1 (no SNI) or localhost.
            None => Some(Arc::clone(&self.fallback_cert)),
            Some(name)
                if name.eq_ignore_ascii_case("localhost") || name.parse::<IpAddr>().is_ok() =>
            {
                Some(Arc::clone(&self.fallback_cert))
            }
            Some(_) => self
                .current_acme()
                .or_else(|| Some(Arc::clone(&self.fallback_cert))),
        }
    }
}

/// Shared in-memory table of active HTTP-01 challenge tokens (`token -> key_authorization`).
#[derive(Clone, Default)]
pub struct AcmeChallenges {
    tokens: Arc<RwLock<HashMap<String, String>>>,
}

impl fmt::Debug for AcmeChallenges {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let active = self
            .tokens
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .len();
        f.debug_struct("AcmeChallenges")
            .field("active_tokens", &active)
            .finish()
    }
}

impl AcmeChallenges {
    pub fn insert(&self, token: String, key_authorization: String) {
        if !is_valid_token(&token) {
            return;
        }
        self.tokens
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(token, key_authorization);
    }

    pub fn remove(&self, token: &str) {
        self.tokens
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(token);
    }

    pub fn get(&self, token: &str) -> Option<String> {
        if !is_valid_token(token) {
            return None;
        }
        self.tokens
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .get(token)
            .cloned()
    }
}

fn is_valid_token(token: &str) -> bool {
    !token.is_empty()
        && token.len() <= 256
        && token
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// Dedicated Axum router exposing ONLY `GET /.well-known/acme-challenge/{token}`.
pub fn http01_router(challenges: AcmeChallenges) -> Router {
    Router::new()
        .route(
            "/.well-known/acme-challenge/{token}",
            get(serve_http01_challenge),
        )
        .with_state(challenges)
}

async fn serve_http01_challenge(
    State(challenges): State<AcmeChallenges>,
    Path(token): Path<String>,
) -> Response {
    let Some(key_auth) = challenges.get(&token) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "application/octet-stream")],
        key_auth,
    )
        .into_response()
}

/// Spawns the standalone HTTP-01 challenge listener with graceful shutdown.
pub fn spawn_http01_server(
    listener: TcpListener,
    challenges: AcmeChallenges,
    mut shutdown_rx: watch::Receiver<bool>,
) -> JoinHandle<()> {
    let app = http01_router(challenges);
    tokio::spawn(async move {
        let shutdown = async move {
            if *shutdown_rx.borrow() {
                return;
            }
            while shutdown_rx.changed().await.is_ok() {
                if *shutdown_rx.borrow() {
                    return;
                }
            }
        };
        if let Err(err) = axum::serve(listener, app)
            .with_graceful_shutdown(shutdown)
            .await
        {
            eprintln!("labtether-hub: ACME HTTP-01 listener exited with error: {err}");
        }
    })
}
