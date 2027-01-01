//! Post-quantum-safe secret vault, single-use enrollment tokens, and agent certificate tracking.

mod agent_access;
mod device_gone;
mod enrollment;
mod vault;

#[cfg(test)]
mod tests;

use std::hint::black_box;
use std::sync::atomic::{Ordering, compiler_fence};

use labtether_pq_crypto::PqError;
use sha2::{Digest, Sha256};
use thiserror::Error;

pub use agent_access::{DeviceAdmission, DeviceCredentialRecord, OwnAccess};
pub use enrollment::{AgentCertificateRecord, EnrollmentManager, EnrollmentTokenRecord};
pub use vault::{SecretMetadata, SecretVault, secret_aad};

/// Errors returned by [`SecretVault`] and [`EnrollmentManager`].
#[derive(Debug, Error)]
pub enum SecretsError {
    #[error("{0}")]
    InvalidInput(&'static str),
    #[error("record not found: {0}")]
    NotFound(String),
    #[error("{0}")]
    Crypto(#[from] PqError),
    #[error("random generation failed")]
    RandomGenerationFailed,
    #[error("secret version overflow")]
    VersionOverflow,
    #[error("timestamp overflow")]
    TimestampOverflow,
    #[error("invalid enrollment token")]
    InvalidToken,
    #[error("enrollment token expired")]
    TokenExpired,
    #[error("enrollment token already used")]
    TokenAlreadyUsed,
    #[error("enrollment token belongs to another device")]
    TokenOfOtherDevice,
    #[error("device {0} already has a credential")]
    DeviceExists(String),
    #[error("device credential belongs to another device")]
    CredentialOfOtherDevice,
    #[error("device credential revoked")]
    DeviceRevoked,
    #[error("enrollment token revoked")]
    TokenRevoked,
    #[error("invalid SHA-256 certificate fingerprint")]
    InvalidFingerprint,
    #[error("certificate fingerprint is already assigned to another asset")]
    DuplicateFingerprint,
    #[error("certificate expiry must not precede start time")]
    InvalidCertificateWindow,
    #[error("certificate fingerprint does not match asset record")]
    FingerprintMismatch,
    #[error("agent certificate revoked")]
    CertificateRevoked,
    #[error("agent certificate is not valid yet")]
    CertificateNotYetValid,
    #[error("agent certificate expired")]
    CertificateExpired,
    #[error("state lock poisoned")]
    LockPoisoned,
}

pub(crate) fn sha256_bytes(input: &[u8]) -> [u8; 32] {
    let digest = Sha256::digest(input);
    let mut out = [0_u8; 32];
    out.copy_from_slice(&digest);
    out
}

pub(crate) fn constant_time_eq(a: &[u8; 32], b: &[u8; 32]) -> u8 {
    let mut diff = 0_u8;
    for i in 0..32 {
        diff |= a[i] ^ b[i];
    }
    u8::from(diff == 0)
}

pub(crate) fn wipe_bytes(buf: &mut [u8]) {
    buf.fill(0);
    compiler_fence(Ordering::SeqCst);
    let _ = black_box(buf);
}

pub(crate) fn validate_trimmed_field<'a>(
    value: &'a str,
    empty_err: &'static str,
    control_err: &'static str,
) -> Result<&'a str, SecretsError> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err(SecretsError::InvalidInput(empty_err));
    }
    if trimmed.chars().any(char::is_control) {
        return Err(SecretsError::InvalidInput(control_err));
    }
    Ok(trimmed)
}
