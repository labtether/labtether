//! SubjectPublicKeyInfo (SPKI) SHA-256 certificate pinning for post-quantum TLS.
//!
//! Matches LabTether's iOS pinning semantics:
//! - If the leaf certificate's SPKI SHA-256 matches the pin, trust succeeds
//!   (private-key possession is proven by the TLS handshake signature).
//! - Otherwise, only an intermediate/CA certificate in the served chain whose
//!   SPKI SHA-256 matches the pin AND that validates the leaf for the target
//!   hostname as the sole trust anchor is accepted.
//! - System root stores are never consulted when a pin is active.

use std::sync::Arc;

use aws_lc_rs::digest::{SHA256, digest};
use rustls::client::WebPkiServerVerifier;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{CryptoProvider, verify_tls12_signature, verify_tls13_signature};
use rustls::{
    CertificateError, ClientConfig, DigitallySignedStruct, Error as TlsError, RootCertStore,
    SignatureScheme,
};
use rustls_pki_types::{CertificateDer, ServerName, UnixTime};

use crate::{PqError, pq_crypto_provider, pq_strict_crypto_provider};

struct DerElement<'a> {
    tag: u8,
    content: &'a [u8],
    whole: &'a [u8],
}

struct DerReader<'a> {
    bytes: &'a [u8],
    offset: usize,
}

impl<'a> DerReader<'a> {
    const fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, offset: 0 }
    }

    const fn is_empty(&self) -> bool {
        self.offset >= self.bytes.len()
    }

    fn next(&mut self) -> Result<DerElement<'a>, PqError> {
        let start = self.offset;
        if self.bytes.len().saturating_sub(start) < 2 {
            return Err(PqError::InvalidDer("truncated TLV header".to_owned()));
        }
        let tag = self.bytes[start];
        let first_len = self.bytes[start + 1];
        let mut cursor = start + 2;
        let len: usize = if first_len < 0x80 {
            usize::from(first_len)
        } else {
            let count = usize::from(first_len & 0x7f);
            if count == 0 || count > 4 {
                return Err(PqError::InvalidDer(
                    "invalid or indefinite DER length".to_owned(),
                ));
            }
            if self.bytes.len().saturating_sub(cursor) < count {
                return Err(PqError::InvalidDer("truncated DER length bytes".to_owned()));
            }
            let len_bytes = &self.bytes[cursor..cursor + count];
            if len_bytes[0] == 0 {
                return Err(PqError::InvalidDer(
                    "non-minimal DER length encoding".to_owned(),
                ));
            }
            let mut value: usize = 0;
            for &byte in len_bytes {
                value = value
                    .checked_shl(8)
                    .and_then(|v| v.checked_add(usize::from(byte)))
                    .ok_or_else(|| PqError::InvalidDer("DER length overflow".to_owned()))?;
            }
            if value < 0x80 {
                return Err(PqError::InvalidDer(
                    "long-form DER length below 128".to_owned(),
                ));
            }
            cursor += count;
            value
        };
        let end = cursor
            .checked_add(len)
            .filter(|&end| end <= self.bytes.len())
            .ok_or_else(|| PqError::InvalidDer("truncated DER element content".to_owned()))?;
        self.offset = end;
        Ok(DerElement {
            tag,
            content: &self.bytes[cursor..end],
            whole: &self.bytes[start..end],
        })
    }

    fn next_tag(&mut self, expected: u8) -> Result<DerElement<'a>, PqError> {
        let elem = self.next()?;
        if elem.tag != expected {
            return Err(PqError::InvalidDer(format!(
                "expected DER tag 0x{expected:02x}, got 0x{:02x}",
                elem.tag
            )));
        }
        Ok(elem)
    }
}

/// Extracts the exact DER-encoded `SubjectPublicKeyInfo` TLV slice from an
/// X.509 certificate. Rejects trailing bytes, truncated lengths, and non-DER
/// length encodings.
pub fn extract_spki_der(cert_der: &[u8]) -> Result<&[u8], PqError> {
    let mut outer = DerReader::new(cert_der);
    let certificate = outer.next_tag(0x30)?;
    if !outer.is_empty() {
        return Err(PqError::InvalidDer(
            "trailing bytes after X.509 certificate".to_owned(),
        ));
    }

    let mut cert_fields = DerReader::new(certificate.content);
    let tbs = cert_fields.next_tag(0x30)?;

    let mut fields = DerReader::new(tbs.content);
    let first = fields.next()?;
    let serial = if first.tag == 0xa0 {
        fields.next()?
    } else {
        first
    };
    if serial.tag != 0x02 {
        return Err(PqError::InvalidDer(
            "missing integer serialNumber in tbsCertificate".to_owned(),
        ));
    }
    let _signature_alg = fields.next_tag(0x30)?;
    let _issuer = fields.next_tag(0x30)?;
    let _validity = fields.next_tag(0x30)?;
    let _subject = fields.next_tag(0x30)?;
    let spki = fields.next_tag(0x30)?;
    Ok(spki.whole)
}

/// Computes the SHA-256 digest of a certificate's DER `SubjectPublicKeyInfo`.
pub fn spki_sha256(cert_der: &[u8]) -> Result<[u8; 32], PqError> {
    let spki = extract_spki_der(cert_der)?;
    let hash = digest(&SHA256, spki);
    let mut out = [0u8; 32];
    out.copy_from_slice(hash.as_ref());
    Ok(out)
}

/// `rustls` server certificate verifier enforcing a single pinned SPKI SHA-256 digest.
#[derive(Debug)]
pub struct SpkiPinVerifier {
    pinned_spki_sha256: [u8; 32],
    provider: Arc<CryptoProvider>,
}

impl SpkiPinVerifier {
    /// Creates a verifier that accepts only chains proving `pinned_spki_sha256`.
    pub fn new(pinned_spki_sha256: [u8; 32], provider: Arc<CryptoProvider>) -> Self {
        Self {
            pinned_spki_sha256,
            provider,
        }
    }
}

impl ServerCertVerifier for SpkiPinVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp_response: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, TlsError> {
        if spki_sha256(end_entity.as_ref()).is_ok_and(|digest| digest == self.pinned_spki_sha256) {
            return Ok(ServerCertVerified::assertion());
        }

        for candidate in intermediates {
            let Ok(digest) = spki_sha256(candidate.as_ref()) else {
                continue;
            };
            if digest != self.pinned_spki_sha256 {
                continue;
            }
            let mut roots = RootCertStore::empty();
            if roots.add(candidate.clone()).is_err() {
                continue;
            }
            let Ok(verifier) = WebPkiServerVerifier::builder_with_provider(
                Arc::new(roots),
                Arc::clone(&self.provider),
            )
            .build() else {
                continue;
            };
            if let Ok(verified) = verifier.verify_server_cert(
                end_entity,
                intermediates,
                server_name,
                ocsp_response,
                now,
            ) {
                return Ok(verified);
            }
        }

        Err(TlsError::InvalidCertificate(
            CertificateError::UnknownIssuer,
        ))
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        verify_tls12_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        verify_tls13_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

/// Builds a [`ClientConfig`] pinned to a single SPKI SHA-256 digest with
/// post-quantum TLS 1.3 (`X25519MLKEM768`) enforced when `strict_pq` is `true`
/// or preferred when `false`.
pub fn pq_client_config_with_spki_pin(
    spki_sha256: [u8; 32],
    strict_pq: bool,
) -> Result<ClientConfig, PqError> {
    let provider = if strict_pq {
        pq_strict_crypto_provider()
    } else {
        pq_crypto_provider()
    };
    let builder = if strict_pq {
        ClientConfig::builder_with_provider(Arc::clone(&provider))
            .with_protocol_versions(&[&rustls::version::TLS13])?
    } else {
        ClientConfig::builder_with_provider(Arc::clone(&provider))
            .with_safe_default_protocol_versions()?
    };
    let verifier = Arc::new(SpkiPinVerifier::new(spki_sha256, provider));
    Ok(builder
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_no_client_auth())
}
