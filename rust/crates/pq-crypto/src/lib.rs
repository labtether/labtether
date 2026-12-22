//! Shared post-quantum cryptography primitives for LabTether.
//!
//! - [`tls`]: `rustls` + `aws-lc-rs` providers and client/server builders that
//!   prefer or enforce hybrid `X25519MLKEM768` key exchange over TLS 1.3.
//! - [`pinning`]: Strict ASN.1 DER SubjectPublicKeyInfo (SPKI) SHA-256 pinning
//!   verifier and client TLS config builder.
//! - [`aead`]: 256-bit authenticated encryption at rest (`AES-256-GCM`) with
//!   random 96-bit nonces and key-material scrubbing.

#![forbid(unsafe_code)]

pub mod aead;
pub mod cert_pin;
pub mod pinning;
pub mod tls;

pub use aead::*;
pub use cert_pin::*;
pub use pinning::*;
pub use tls::*;

/// Errors returned by post-quantum TLS configuration and at-rest encryption.
#[derive(Debug, thiserror::Error)]
pub enum PqError {
    /// Building a `rustls` client or server configuration failed.
    #[error("TLS configuration failed: {0}")]
    Tls(#[from] rustls::Error),

    /// Loading platform root certificates produced no usable trust anchors.
    #[error("failed to load native root certificates: {0}")]
    NativeCerts(String),

    /// Parsing a PEM-encoded certificate or private key failed.
    #[error("invalid PEM material: {0}")]
    InvalidPem(String),

    /// Parsing a DER-encoded X.509 certificate failed.
    #[error("invalid DER certificate: {0}")]
    InvalidDer(String),

    /// Operating system random byte generation failed.
    #[error("cryptographic random generation failed")]
    RandomGenerationFailed,

    /// Key bytes were rejected by `aws-lc-rs`.
    #[error("invalid AES-256-GCM key material")]
    InvalidKey,

    /// AEAD encryption failed.
    #[error("AES-256-GCM encryption failed")]
    EncryptFailed,

    /// AEAD authentication or decryption failed.
    #[error("AES-256-GCM authentication or decryption failed")]
    DecryptFailed,

    /// Sealed payload is shorter than the version, nonce, and tag framing.
    #[error("sealed payload is too short")]
    CiphertextTooShort,

    /// Sealed payload starts with an unknown format version byte.
    #[error("unsupported sealed payload version: 0x{0:02x}")]
    UnsupportedVersion(u8),
}
