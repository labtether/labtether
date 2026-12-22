//! Single-use enrollment token issuance, redemption, and agent certificate verification.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::RwLock;

use aws_lc_rs::rand;
use data_encoding::{BASE64URL_NOPAD, HEXLOWER};
use labtether_protocol::canonical_enrollment_asset_id;
use serde::{Deserialize, Serialize};

use super::agent_access::{StoredCredential, check_device, revoke_credentials_of_token};
use super::{SecretsError, constant_time_eq, sha256_bytes, validate_trimmed_field, wipe_bytes};

const TOKEN_RANDOM_BYTES: usize = 32;
const TOKEN_ID_BYTES: usize = 16;
const SHA256_HEX_LEN: usize = 64;

/// Stored metadata for an enrollment token. Never holds the plaintext token.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnrollmentTokenRecord {
    pub id: String,
    #[serde(skip_serializing)]
    pub token_hash: String,
    pub label: String,
    pub created_by: String,
    pub created_unix: i64,
    pub expires_unix: i64,
    pub used_unix: Option<i64>,
    pub used_by_asset_id: Option<String>,
    pub revoked: bool,
    /// The only device that may use this token. It may then replace that device's access.
    #[serde(default)]
    pub asset_id: Option<String>,
}

impl fmt::Debug for EnrollmentTokenRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EnrollmentTokenRecord")
            .field("id", &self.id)
            .field("token_hash", &"[REDACTED]")
            .field("label", &self.label)
            .field("created_by", &self.created_by)
            .field("created_unix", &self.created_unix)
            .field("expires_unix", &self.expires_unix)
            .field("used_unix", &self.used_unix)
            .field("used_by_asset_id", &self.used_by_asset_id)
            .field("revoked", &self.revoked)
            .field("asset_id", &self.asset_id)
            .finish()
    }
}

/// Stored metadata for an enrolled agent certificate.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentCertificateRecord {
    pub asset_id: String,
    pub fingerprint_sha256: String,
    pub subject: String,
    pub not_before_unix: i64,
    pub not_after_unix: i64,
    pub revoked: bool,
    pub revoked_unix: Option<i64>,
}

pub(super) struct StoredToken {
    pub(super) hash_bytes: [u8; 32],
    pub(super) record: EnrollmentTokenRecord,
}

#[derive(Default)]
pub(super) struct EnrollmentState {
    pub(super) tokens: BTreeMap<String, StoredToken>,
    pub(super) certificates: BTreeMap<String, AgentCertificateRecord>,
    pub(super) credentials: BTreeMap<String, StoredCredential>,
}

/// Thread-safe manager for single-use enrollment tokens and agent certificate records.
#[derive(Default)]
pub struct EnrollmentManager {
    pub(super) inner: RwLock<EnrollmentState>,
}

impl fmt::Debug for EnrollmentManager {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let counts = self
            .inner
            .read()
            .map(|guard| (guard.tokens.len(), guard.certificates.len()))
            .ok();
        f.debug_struct("EnrollmentManager")
            .field("token_count", &counts.map(|c| c.0))
            .field("certificate_count", &counts.map(|c| c.1))
            .finish()
    }
}

impl EnrollmentManager {
    /// Creates an empty enrollment manager.
    pub fn new() -> Self {
        Self::default()
    }

    /// Generates a random 32-byte base64url enrollment token, stores only its
    /// SHA-256 hash, and returns `(plaintext_token, record)`.
    pub fn issue_token(
        &self,
        label: &str,
        created_by: &str,
        ttl_secs: i64,
        now: i64,
    ) -> Result<(String, EnrollmentTokenRecord), SecretsError> {
        self.issue_token_for(label, created_by, ttl_secs, now, None)
    }

    /// Like [`Self::issue_token`], for the device `asset_id` only.
    pub fn issue_token_for(
        &self,
        label: &str,
        created_by: &str,
        ttl_secs: i64,
        now: i64,
        asset_id: Option<&str>,
    ) -> Result<(String, EnrollmentTokenRecord), SecretsError> {
        let asset_id = asset_id.map(canonical_enrollment_asset_id);
        if asset_id.as_deref() == Some("") {
            return Err(SecretsError::InvalidInput("asset_id must not be empty"));
        }
        let label = validate_trimmed_field(
            label,
            "enrollment token label must not be empty",
            "enrollment token label must not contain control characters",
        )?;
        let created_by = validate_trimmed_field(
            created_by,
            "enrollment token creator must not be empty",
            "enrollment token creator must not contain control characters",
        )?;
        if ttl_secs <= 0 {
            return Err(SecretsError::InvalidInput(
                "enrollment token TTL must be positive",
            ));
        }
        let expires_unix = now
            .checked_add(ttl_secs)
            .ok_or(SecretsError::TimestampOverflow)?;

        let mut token_bytes = [0_u8; TOKEN_RANDOM_BYTES];
        rand::fill(&mut token_bytes).map_err(|_| SecretsError::RandomGenerationFailed)?;
        let plaintext = BASE64URL_NOPAD.encode(&token_bytes);
        wipe_bytes(&mut token_bytes);

        let hash_bytes = sha256_bytes(plaintext.as_bytes());
        let token_hash = HEXLOWER.encode(&hash_bytes);

        let mut guard = self.inner.write().map_err(|_| SecretsError::LockPoisoned)?;
        let id = allocate_token_id(&guard.tokens)?;
        let record = EnrollmentTokenRecord {
            id: id.clone(),
            token_hash,
            label: label.to_owned(),
            created_by: created_by.to_owned(),
            created_unix: now,
            expires_unix,
            used_unix: None,
            used_by_asset_id: None,
            revoked: false,
            asset_id,
        };
        guard.tokens.insert(
            id,
            StoredToken {
                hash_bytes,
                record: record.clone(),
            },
        );
        Ok((plaintext, record))
    }

    /// Marks an issued enrollment token as revoked so it cannot be redeemed, and revokes the
    /// credential of the device that joined with it.
    pub fn revoke_token(
        &self,
        token_id: &str,
        now: i64,
    ) -> Result<EnrollmentTokenRecord, SecretsError> {
        let token_id = validate_trimmed_field(
            token_id,
            "enrollment token ID must not be empty",
            "enrollment token ID must not contain control characters",
        )?;
        let mut guard = self.inner.write().map_err(|_| SecretsError::LockPoisoned)?;
        let entry = guard
            .tokens
            .get_mut(token_id)
            .ok_or_else(|| SecretsError::NotFound(token_id.to_owned()))?;
        entry.record.revoked = true;
        let record = entry.record.clone();
        revoke_credentials_of_token(&mut guard, token_id, now);
        Ok(record)
    }

    /// Redeems a single-use enrollment token and registers the agent certificate atomically.
    #[allow(clippy::too_many_arguments)]
    pub fn redeem_token(
        &self,
        plaintext: &str,
        asset_id: &str,
        cert_fingerprint: &str,
        subject: &str,
        not_before: i64,
        not_after: i64,
        now: i64,
    ) -> Result<AgentCertificateRecord, SecretsError> {
        if plaintext.is_empty() {
            return Err(SecretsError::InvalidToken);
        }
        let asset_id = canonical_enrollment_asset_id(asset_id);
        if asset_id.is_empty() {
            return Err(SecretsError::InvalidInput("asset_id must not be empty"));
        }
        let (fingerprint_sha256, _) = normalize_fingerprint_sha256(cert_fingerprint)?;
        let subject = subject.trim();
        if subject.chars().any(char::is_control) {
            return Err(SecretsError::InvalidInput(
                "certificate subject must not contain control characters",
            ));
        }
        if not_after < not_before {
            return Err(SecretsError::InvalidCertificateWindow);
        }

        let candidate_hash = sha256_bytes(plaintext.as_bytes());
        let mut guard = self.inner.write().map_err(|_| SecretsError::LockPoisoned)?;
        let hashes = guard
            .tokens
            .iter()
            .map(|(id, token)| (id, &token.hash_bytes));
        let token_id = find_by_hash(hashes, &candidate_hash)
            .cloned()
            .ok_or(SecretsError::InvalidToken)?;

        {
            let token = guard
                .tokens
                .get(&token_id)
                .expect("matched token id exists");
            if token.record.revoked {
                return Err(SecretsError::TokenRevoked);
            }
            if token.record.used_unix.is_some() {
                return Err(SecretsError::TokenAlreadyUsed);
            }
            if now >= token.record.expires_unix {
                return Err(SecretsError::TokenExpired);
            }
            check_device(&guard, &token.record, &asset_id)?;
        }

        let duplicate = guard.certificates.iter().any(|(existing_asset, cert)| {
            existing_asset != &asset_id && cert.fingerprint_sha256 == fingerprint_sha256
        });
        if duplicate {
            return Err(SecretsError::DuplicateFingerprint);
        }

        let token = guard
            .tokens
            .get_mut(&token_id)
            .expect("matched token id exists");
        token.record.used_unix = Some(now);
        token.record.used_by_asset_id = Some(asset_id.clone());

        let cert = AgentCertificateRecord {
            asset_id: asset_id.clone(),
            fingerprint_sha256,
            subject: subject.to_owned(),
            not_before_unix: not_before,
            not_after_unix: not_after,
            revoked: false,
            revoked_unix: None,
        };
        guard.certificates.insert(asset_id, cert.clone());
        Ok(cert)
    }

    /// Verifies that an asset's certificate matches `fingerprint`, is not
    /// revoked, and is valid at `now`.
    pub fn verify_agent_cert(
        &self,
        asset_id: &str,
        fingerprint: &str,
        now: i64,
    ) -> Result<AgentCertificateRecord, SecretsError> {
        let asset_id = canonical_enrollment_asset_id(asset_id);
        if asset_id.is_empty() {
            return Err(SecretsError::InvalidInput("asset_id must not be empty"));
        }
        let (_, candidate_bytes) = normalize_fingerprint_sha256(fingerprint)?;

        let guard = self.inner.read().map_err(|_| SecretsError::LockPoisoned)?;
        let cert = guard
            .certificates
            .get(&asset_id)
            .ok_or_else(|| SecretsError::NotFound(asset_id.clone()))?;
        let (_, stored_bytes) = normalize_fingerprint_sha256(&cert.fingerprint_sha256)?;
        if constant_time_eq(&stored_bytes, &candidate_bytes) != 1 {
            return Err(SecretsError::FingerprintMismatch);
        }
        if cert.revoked {
            return Err(SecretsError::CertificateRevoked);
        }
        if now < cert.not_before_unix {
            return Err(SecretsError::CertificateNotYetValid);
        }
        if now >= cert.not_after_unix {
            return Err(SecretsError::CertificateExpired);
        }
        Ok(cert.clone())
    }

    /// Revokes the certificate registered for `asset_id`, keeping the original
    /// revocation timestamp on repeated calls.
    pub fn revoke_agent_cert(
        &self,
        asset_id: &str,
        now: i64,
    ) -> Result<AgentCertificateRecord, SecretsError> {
        let asset_id = canonical_enrollment_asset_id(asset_id);
        if asset_id.is_empty() {
            return Err(SecretsError::InvalidInput("asset_id must not be empty"));
        }
        let mut guard = self.inner.write().map_err(|_| SecretsError::LockPoisoned)?;
        let cert = guard
            .certificates
            .get_mut(&asset_id)
            .ok_or_else(|| SecretsError::NotFound(asset_id.clone()))?;
        if !cert.revoked {
            cert.revoked = true;
            cert.revoked_unix = Some(now);
        }
        Ok(cert.clone())
    }

    /// Returns all registered agent certificate records ordered by `asset_id`.
    pub fn list_certificates(&self) -> Vec<AgentCertificateRecord> {
        let guard = self.inner.read().unwrap_or_else(|e| e.into_inner());
        guard.certificates.values().cloned().collect()
    }

    /// Hydrates a persisted enrollment token record (by SHA-256 hex digest).
    pub fn import_token(&self, record: EnrollmentTokenRecord) -> Result<(), SecretsError> {
        let (_, hash_bytes) = normalize_fingerprint_sha256(&record.token_hash)?;
        let mut guard = self.inner.write().map_err(|_| SecretsError::LockPoisoned)?;
        guard
            .tokens
            .insert(record.id.clone(), StoredToken { hash_bytes, record });
        Ok(())
    }

    /// Hydrates a persisted agent certificate record.
    pub fn import_certificate(&self, cert: AgentCertificateRecord) -> Result<(), SecretsError> {
        let mut guard = self.inner.write().map_err(|_| SecretsError::LockPoisoned)?;
        guard.certificates.insert(cert.asset_id.clone(), cert);
        Ok(())
    }

    /// Returns metadata for all enrollment tokens ordered by token ID.
    pub fn list_tokens(&self) -> Vec<EnrollmentTokenRecord> {
        let guard = self.inner.read().unwrap_or_else(|e| e.into_inner());
        guard
            .tokens
            .values()
            .map(|entry| entry.record.clone())
            .collect()
    }
}

fn allocate_token_id(existing: &BTreeMap<String, StoredToken>) -> Result<String, SecretsError> {
    let mut id_bytes = [0_u8; TOKEN_ID_BYTES];
    loop {
        rand::fill(&mut id_bytes).map_err(|_| SecretsError::RandomGenerationFailed)?;
        let id = HEXLOWER.encode(&id_bytes);
        if !existing.contains_key(&id) {
            return Ok(id);
        }
    }
}

/// Compares every stored hash, so the time taken says nothing about a match.
pub(super) fn find_by_hash<'a, T>(
    hashes: impl Iterator<Item = (T, &'a [u8; 32])>,
    candidate: &[u8; 32],
) -> Option<T> {
    let mut found = None;
    for (item, hash) in hashes {
        if constant_time_eq(hash, candidate) == 1 {
            found = Some(item);
        }
    }
    found
}

pub(super) fn random_bytes<const N: usize>() -> Result<[u8; N], SecretsError> {
    let mut bytes = [0_u8; N];
    rand::fill(&mut bytes).map_err(|_| SecretsError::RandomGenerationFailed)?;
    Ok(bytes)
}

pub(super) fn normalize_fingerprint_sha256(raw: &str) -> Result<(String, [u8; 32]), SecretsError> {
    let trimmed = raw.trim();
    let without_prefix = if let Some(rest) = trimmed.strip_prefix("sha256:") {
        rest
    } else if let Some(rest) = trimmed.strip_prefix("SHA256:") {
        rest
    } else {
        trimmed
    };
    let compact: String = without_prefix
        .chars()
        .filter(|c| *c != ':')
        .map(|c| c.to_ascii_lowercase())
        .collect();
    if compact.len() != SHA256_HEX_LEN {
        return Err(SecretsError::InvalidFingerprint);
    }
    let decoded = HEXLOWER
        .decode(compact.as_bytes())
        .map_err(|_| SecretsError::InvalidFingerprint)?;
    let mut bytes = [0_u8; 32];
    bytes.copy_from_slice(&decoded);
    Ok((compact, bytes))
}
