//! Trust in exactly one certificate, by the SHA-256 fingerprint that a server shows for it.
//!
//! Appliances such as Proxmox VE sign their own certificate and print its fingerprint. A person
//! compares the two once. From then on only that certificate is accepted.

use std::fmt;
use std::sync::{Arc, Mutex, PoisonError};

use aws_lc_rs::digest::{SHA256, digest};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{CryptoProvider, verify_tls12_signature, verify_tls13_signature};
use rustls::{
    CertificateError, ClientConfig, DigitallySignedStruct, Error as TlsError, SignatureScheme,
};
use rustls_pki_types::{CertificateDer, ServerName, UnixTime};

use crate::{PqError, pq_crypto_provider};

/// SHA-256 of a whole certificate, as servers and browsers show it.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct CertFingerprint([u8; 32]);

impl CertFingerprint {
    pub fn of(cert_der: &[u8]) -> Self {
        let mut bytes = [0_u8; 32];
        bytes.copy_from_slice(digest(&SHA256, cert_der).as_ref());
        Self(bytes)
    }

    /// Reads 64 hex digits, with or without colons or spaces.
    pub fn parse(text: &str) -> Option<Self> {
        let mut digits = Vec::with_capacity(64);
        for c in text.trim().chars() {
            match c {
                ':' | ' ' => {}
                c => digits.push(u8::try_from(c.to_digit(16)?).ok()?),
            }
        }
        if digits.len() != 64 {
            return None;
        }
        let mut bytes = [0_u8; 32];
        for (byte, pair) in bytes.iter_mut().zip(digits.as_chunks::<2>().0) {
            *byte = pair[0] << 4 | pair[1];
        }
        Some(Self(bytes))
    }
}

/// `AB:CD:...`, the way Proxmox VE, Proxmox Backup Server and browsers write it.
impl fmt::Display for CertFingerprint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (index, byte) in self.0.iter().enumerate() {
            let colon = if index == 0 { "" } else { ":" };
            write!(f, "{colon}{byte:02X}")?;
        }
        Ok(())
    }
}

impl fmt::Debug for CertFingerprint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self}")
    }
}

/// The certificate that a server showed while [`pq_client_config_to_look`] looked at it.
#[derive(Debug, Clone, Default)]
pub struct SeenCertificate(Arc<Mutex<Option<CertFingerprint>>>);

impl SeenCertificate {
    pub fn get(&self) -> Option<CertFingerprint> {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[derive(Debug)]
struct Verifier {
    /// `None` accepts nothing and only writes down what the server shows.
    pinned: Option<CertFingerprint>,
    seen: SeenCertificate,
    provider: Arc<CryptoProvider>,
}

impl ServerCertVerifier for Verifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, TlsError> {
        let shown = CertFingerprint::of(end_entity.as_ref());
        *self.seen.0.lock().unwrap_or_else(PoisonError::into_inner) = Some(shown);
        // The signature checks below prove that the server also has the private key.
        if self.pinned == Some(shown) {
            return Ok(ServerCertVerified::assertion());
        }
        Err(TlsError::InvalidCertificate(
            CertificateError::ApplicationVerificationFailure,
        ))
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        let algorithms = &self.provider.signature_verification_algorithms;
        verify_tls12_signature(message, cert, dss, algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        let algorithms = &self.provider.signature_verification_algorithms;
        verify_tls13_signature(message, cert, dss, algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        let algorithms = &self.provider.signature_verification_algorithms;
        algorithms.supported_schemes()
    }
}

/// A [`ClientConfig`] that accepts the certificate with this fingerprint and no other one.
/// `X25519MLKEM768` is preferred.
pub fn pq_client_config_with_cert_pin(pinned: CertFingerprint) -> Result<ClientConfig, PqError> {
    Ok(config(Some(pinned))?.0)
}

/// A [`ClientConfig`] that refuses every server, so nothing can be sent with it. The refused
/// handshake leaves the fingerprint of the server's certificate behind.
pub fn pq_client_config_to_look() -> Result<(ClientConfig, SeenCertificate), PqError> {
    config(None)
}

fn config(pinned: Option<CertFingerprint>) -> Result<(ClientConfig, SeenCertificate), PqError> {
    let (provider, seen) = (pq_crypto_provider(), SeenCertificate::default());
    let verifier = Verifier {
        pinned,
        seen: seen.clone(),
        provider: Arc::clone(&provider),
    };
    let config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(verifier))
        .with_no_client_auth();
    Ok((config, seen))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use rustls_pki_types::{PrivateKeyDer, ServerName};
    use tokio::net::{TcpListener, TcpStream};
    use tokio_rustls::{TlsAcceptor, TlsConnector};

    use super::*;
    use crate::pq_server_config;

    fn certificate() -> (CertificateDer<'static>, PrivateKeyDer<'static>) {
        let names = vec!["pve01.example.test".to_owned()];
        let made = rcgen::generate_simple_self_signed(names).expect("certificate");
        let key = PrivateKeyDer::try_from(made.signing_key.serialize_der()).expect("key");
        (made.cert.der().clone(), key)
    }

    async fn connects(config: ClientConfig) -> (bool, CertFingerprint) {
        let (cert, key) = certificate();
        connects_to(config, cert, key).await
    }

    async fn connects_to(
        config: ClientConfig,
        cert: CertificateDer<'static>,
        key: PrivateKeyDer<'static>,
    ) -> (bool, CertFingerprint) {
        let shown = CertFingerprint::of(cert.as_ref());
        let server = pq_server_config(vec![cert], key, false).expect("server");
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("listen");
        let address = listener.local_addr().expect("address");
        tokio::spawn(async move {
            let (stream, _) = listener.accept().await.expect("accept");
            let _ = TlsAcceptor::from(Arc::new(server)).accept(stream).await;
        });
        let stream = TcpStream::connect(address).await.expect("connect");
        // An appliance is often reached by an address that is not in its certificate.
        let name = ServerName::try_from("192.0.2.10").expect("name");
        let connector = TlsConnector::from(Arc::new(config));
        (connector.connect(name, stream).await.is_ok(), shown)
    }

    /// Risk: with a pinned fingerprint the Hub sends its token to a server with another
    /// certificate, or looking at a certificate already counts as trusting it.
    #[tokio::test]
    async fn only_the_pinned_certificate_is_accepted() {
        let (cert, key) = certificate();
        let pinned = CertFingerprint::of(cert.as_ref());
        let config = pq_client_config_with_cert_pin(pinned).expect("config");
        assert!(connects_to(config.clone(), cert, key).await.0);
        assert!(!connects(config).await.0);

        let (config, seen) = pq_client_config_to_look().expect("config");
        let (connected, shown) = connects(config).await;
        assert!(!connected);
        assert_eq!(seen.get(), Some(shown));
    }

    /// Risk: a fingerprint copied from the server is refused, or a cut-off one is accepted.
    #[test]
    fn reads_a_fingerprint_the_way_servers_write_it() {
        let print = CertFingerprint::of(b"certificate");
        let written = print.to_string();
        assert_eq!(written.len(), 95);
        assert_eq!(CertFingerprint::parse(&format!(" {written} ")), Some(print));
        let plain = written.replace(':', "").to_lowercase();
        assert_eq!(CertFingerprint::parse(&plain), Some(print));
        assert_eq!(CertFingerprint::parse(&written[..92]), None);
        assert_eq!(CertFingerprint::parse(&format!("{plain}00")), None);
    }
}
