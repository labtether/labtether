//! Post-quantum TLS 1.3 providers and builders backed by `aws-lc-rs`.

use std::sync::{Arc, PoisonError, RwLock};

use rustls::crypto::{CryptoProvider, aws_lc_rs};
use rustls::server::{ClientHello, ResolvesServerCert};
use rustls::sign::CertifiedKey;
use rustls::{ClientConfig, NamedGroup, RootCertStore, ServerConfig};
use rustls_pki_types::pem::PemObject;
use rustls_pki_types::{CertificateDer, PrivateKeyDer};

use crate::PqError;

/// Returns an `aws-lc-rs` [`CryptoProvider`] with hybrid `X25519MLKEM768`
/// placed first in `kx_groups`.
///
/// Connections negotiate hybrid post-quantum key exchange whenever the peer
/// supports it, while retaining fallback groups for external servers that do
/// not yet advertise ML-KEM.
pub fn pq_crypto_provider() -> Arc<CryptoProvider> {
    let mut provider = aws_lc_rs::default_provider();
    let pq_primary = aws_lc_rs::kx_group::X25519MLKEM768;
    provider
        .kx_groups
        .retain(|group| group.name() != pq_primary.name());
    provider.kx_groups.insert(0, pq_primary);
    Arc::new(provider)
}

/// Returns an `aws-lc-rs` [`CryptoProvider`] restricted to hybrid
/// `X25519MLKEM768` key exchange only.
///
/// Use this on internal LabTether links (Hub <-> Agent, Hub <-> Client) where
/// classical-only key exchange downgrade must fail closed.
pub fn pq_strict_crypto_provider() -> Arc<CryptoProvider> {
    let mut provider = aws_lc_rs::default_provider();
    provider.kx_groups = vec![aws_lc_rs::kx_group::X25519MLKEM768];
    Arc::new(provider)
}

/// Returns `true` when `group` uses a post-quantum or hybrid ML-KEM key
/// exchange algorithm.
pub const fn is_post_quantum_kx(group: NamedGroup) -> bool {
    matches!(
        group,
        NamedGroup::X25519MLKEM768
            | NamedGroup::secp256r1MLKEM768
            | NamedGroup::secp384r1MLKEM1024
            | NamedGroup::MLKEM512
            | NamedGroup::MLKEM768
            | NamedGroup::MLKEM1024
    )
}

/// Loads the operating system's native root certificates into a
/// [`RootCertStore`].
///
/// Individual unreadable store entries are tolerated when at least one valid
/// trust anchor loads; returns [`PqError::NativeCerts`] if none load.
pub fn native_root_cert_store() -> Result<RootCertStore, PqError> {
    let native = rustls_native_certs::load_native_certs();
    let mut roots = RootCertStore::empty();
    let (added, _) = roots.add_parsable_certificates(native.certs);
    if added == 0 {
        let detail = native.errors.into_iter().next().map_or_else(
            || "no valid root certificates found".to_owned(),
            |err| err.to_string(),
        );
        return Err(PqError::NativeCerts(detail));
    }
    Ok(roots)
}

/// Parses one or more X.509 certificates from PEM-encoded bytes.
///
/// Returns [`PqError::InvalidPem`] if the input contains malformed PEM or no
/// certificate blocks.
pub fn load_pem_certs(pem: &[u8]) -> Result<Vec<CertificateDer<'static>>, PqError> {
    let certs: Vec<CertificateDer<'static>> = CertificateDer::pem_slice_iter(pem)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|err| PqError::InvalidPem(err.to_string()))?;
    if certs.is_empty() {
        return Err(PqError::InvalidPem("no PEM certificates found".to_owned()));
    }
    Ok(certs)
}

/// Parses a private key (PKCS#8, PKCS#1, or SEC1) from PEM-encoded bytes.
///
/// Returns [`PqError::InvalidPem`] if the input is empty, malformed, or does
/// not contain a supported private key block.
pub fn load_pem_private_key(pem: &[u8]) -> Result<PrivateKeyDer<'static>, PqError> {
    PrivateKeyDer::from_pem_slice(pem).map_err(|err| PqError::InvalidPem(err.to_string()))
}

/// Builds a [`RootCertStore`] from PEM-encoded CA certificates.
///
/// Returns [`PqError::InvalidPem`] if the PEM contains no valid certificates or
/// none can be added as trust anchors.
pub fn root_cert_store_from_pem(pem: &[u8]) -> Result<RootCertStore, PqError> {
    let certs = load_pem_certs(pem)?;
    let mut roots = RootCertStore::empty();
    let (added, _) = roots.add_parsable_certificates(certs);
    if added == 0 {
        return Err(PqError::InvalidPem(
            "no valid root certificates found".to_owned(),
        ));
    }
    Ok(roots)
}

/// Builds a [`ClientConfig`] backed by [`pq_strict_crypto_provider`] (when
/// `strict_pq` is `true`) or [`pq_crypto_provider`] (when `strict_pq` is
/// `false`).
///
/// When `strict_pq` is `true`, protocol versions are restricted to TLS 1.3 and
/// only `X25519MLKEM768` is offered. Otherwise safe default protocol versions
/// (TLS 1.3 preferred) and post-quantum-first key exchange groups are enabled.
pub fn pq_client_config(roots: RootCertStore, strict_pq: bool) -> Result<ClientConfig, PqError> {
    let builder = if strict_pq {
        ClientConfig::builder_with_provider(pq_strict_crypto_provider())
            .with_protocol_versions(&[&rustls::version::TLS13])?
    } else {
        ClientConfig::builder_with_provider(pq_crypto_provider())
            .with_safe_default_protocol_versions()?
    };
    Ok(builder.with_root_certificates(roots).with_no_client_auth())
}

/// Builds a TLS 1.3 [`ServerConfig`] backed by [`pq_strict_crypto_provider`]
/// (when `strict_pq` is `true`) or [`pq_crypto_provider`] (when `strict_pq` is
/// `false`).
pub fn pq_server_config(
    certs: Vec<CertificateDer<'static>>,
    key: PrivateKeyDer<'static>,
    strict_pq: bool,
) -> Result<ServerConfig, PqError> {
    pq_server_config_with_identity(Arc::new(ServerIdentity::new(certs, key)?), strict_pq)
}

/// The certificate chain and key a running server shows. [`ServerIdentity::replace`] changes
/// them for the connections that follow and leaves the open ones alone.
#[derive(Debug)]
pub struct ServerIdentity(RwLock<Arc<CertifiedKey>>);

impl ServerIdentity {
    /// Fails when the key does not belong to the first certificate.
    pub fn new(
        certs: Vec<CertificateDer<'static>>,
        key: PrivateKeyDer<'static>,
    ) -> Result<Self, PqError> {
        Ok(Self(RwLock::new(certified_key(certs, key)?)))
    }

    /// Fails like [`ServerIdentity::new`], and then keeps what it has.
    pub fn replace(
        &self,
        certs: Vec<CertificateDer<'static>>,
        key: PrivateKeyDer<'static>,
    ) -> Result<(), PqError> {
        let new = certified_key(certs, key)?;
        *self.0.write().unwrap_or_else(PoisonError::into_inner) = new;
        Ok(())
    }

    /// The certificate chain in use, the server's own certificate first.
    pub fn certs(&self) -> Vec<CertificateDer<'static>> {
        self.current().cert.clone()
    }

    fn current(&self) -> Arc<CertifiedKey> {
        Arc::clone(&self.0.read().unwrap_or_else(PoisonError::into_inner))
    }
}

impl ResolvesServerCert for ServerIdentity {
    fn resolve(&self, _hello: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        Some(self.current())
    }
}

fn certified_key(
    certs: Vec<CertificateDer<'static>>,
    key: PrivateKeyDer<'static>,
) -> Result<Arc<CertifiedKey>, PqError> {
    let provider = aws_lc_rs::default_provider();
    Ok(Arc::new(CertifiedKey::from_der(certs, key, &provider)?))
}

/// Like [`pq_server_config`], for a server whose certificate can change while it runs.
pub fn pq_server_config_with_identity(
    identity: Arc<ServerIdentity>,
    strict_pq: bool,
) -> Result<ServerConfig, PqError> {
    let provider = if strict_pq {
        pq_strict_crypto_provider()
    } else {
        pq_crypto_provider()
    };
    let config = ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .with_no_client_auth()
        .with_cert_resolver(identity);
    Ok(config)
}
