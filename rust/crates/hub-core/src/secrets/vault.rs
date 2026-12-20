//! AES-256-GCM secret vault with strict scope, name, and version AAD binding.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::RwLock;

use labtether_pq_crypto::SealKey;
use serde::{Deserialize, Serialize};

use super::{SecretsError, wipe_bytes};

/// Non-secret metadata describing a stored entry in [`SecretVault`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecretMetadata {
    pub scope: String,
    pub name: String,
    pub version: i64,
    pub created_unix: i64,
    pub updated_unix: i64,
}

struct EncryptedEntry {
    scope: String,
    name: String,
    version: i64,
    ciphertext: Vec<u8>,
    created_unix: i64,
    updated_unix: i64,
}

impl fmt::Debug for EncryptedEntry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EncryptedEntry")
            .field("scope", &self.scope)
            .field("name", &self.name)
            .field("version", &self.version)
            .field("ciphertext", &"[REDACTED]")
            .field("created_unix", &self.created_unix)
            .field("updated_unix", &self.updated_unix)
            .finish()
    }
}

impl EncryptedEntry {
    fn metadata(&self) -> SecretMetadata {
        SecretMetadata {
            scope: self.scope.clone(),
            name: self.name.clone(),
            version: self.version,
            created_unix: self.created_unix,
            updated_unix: self.updated_unix,
        }
    }
}

struct VaultState {
    master_key: SealKey,
    entries: BTreeMap<(String, String), EncryptedEntry>,
}

/// Thread-safe encrypted secret store backed by `AES-256-GCM`.
///
/// Every ciphertext is authenticated with AAD
/// `labtether:secret:v1:{scope}:{name}:v{version}`. Colons and control
/// characters are rejected in `scope` and `name` so the AAD mapping stays
/// unambiguous across distinct rows.
pub struct SecretVault {
    inner: RwLock<VaultState>,
}

impl fmt::Debug for SecretVault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let entry_count = self.inner.read().map(|guard| guard.entries.len()).ok();
        f.debug_struct("SecretVault")
            .field("master_key", &"[REDACTED]")
            .field("entry_count", &entry_count)
            .finish()
    }
}

/// Builds the canonical AAD bound to a secret's scope, name, and version.
pub fn secret_aad(scope: &str, name: &str, version: i64) -> Result<String, SecretsError> {
    validate_aad_segment(scope, "secret scope")?;
    validate_aad_segment(name, "secret name")?;
    if version < 1 {
        return Err(SecretsError::InvalidInput(
            "secret version must be at least 1",
        ));
    }
    Ok(format!("labtether:secret:v1:{scope}:{name}:v{version}"))
}

fn validate_aad_segment(value: &str, label: &str) -> Result<(), SecretsError> {
    if value.trim().is_empty() || value != value.trim() {
        return Err(match label {
            "secret scope" => SecretsError::InvalidInput(
                "secret scope must be non-empty without outer whitespace",
            ),
            _ => {
                SecretsError::InvalidInput("secret name must be non-empty without outer whitespace")
            }
        });
    }
    if value.contains(':') {
        return Err(match label {
            "secret scope" => SecretsError::InvalidInput("secret scope must not contain ':'"),
            _ => SecretsError::InvalidInput("secret name must not contain ':'"),
        });
    }
    if value.chars().any(char::is_control) {
        return Err(match label {
            "secret scope" => {
                SecretsError::InvalidInput("secret scope must not contain control characters")
            }
            _ => SecretsError::InvalidInput("secret name must not contain control characters"),
        });
    }
    Ok(())
}

impl SecretVault {
    /// Creates a new vault using `master_key`.
    pub fn new(master_key: SealKey) -> Self {
        Self {
            inner: RwLock::new(VaultState {
                master_key,
                entries: BTreeMap::new(),
            }),
        }
    }

    /// Creates a new vault with a randomly generated AES-256-GCM master key.
    pub fn generate() -> Result<Self, SecretsError> {
        Ok(Self::new(SealKey::generate()?))
    }

    /// Encrypts and stores `plaintext` under `(scope, name)`, incrementing the
    /// entry version when replacing an existing secret.
    pub fn put_secret(
        &self,
        scope: &str,
        name: &str,
        plaintext: &[u8],
        now: i64,
    ) -> Result<SecretMetadata, SecretsError> {
        validate_aad_segment(scope, "secret scope")?;
        validate_aad_segment(name, "secret name")?;

        let mut guard = self.inner.write().map_err(|_| SecretsError::LockPoisoned)?;
        let key = (scope.to_owned(), name.to_owned());
        let (version, created_unix) = match guard.entries.get(&key) {
            Some(existing) => (
                existing
                    .version
                    .checked_add(1)
                    .ok_or(SecretsError::VersionOverflow)?,
                existing.created_unix,
            ),
            None => (1, now),
        };
        let aad = secret_aad(scope, name, version)?;
        let ciphertext = guard.master_key.seal(aad.as_bytes(), plaintext)?;

        let entry = EncryptedEntry {
            scope: key.0.clone(),
            name: key.1.clone(),
            version,
            ciphertext,
            created_unix,
            updated_unix: now,
        };
        let meta = entry.metadata();
        guard.entries.insert(key, entry);
        Ok(meta)
    }

    /// Authenticates and decrypts the secret stored at `(scope, name)`.
    pub fn get_secret(&self, scope: &str, name: &str) -> Result<Vec<u8>, SecretsError> {
        validate_aad_segment(scope, "secret scope")?;
        validate_aad_segment(name, "secret name")?;

        let guard = self.inner.read().map_err(|_| SecretsError::LockPoisoned)?;
        let key = (scope.to_owned(), name.to_owned());
        let entry = guard
            .entries
            .get(&key)
            .ok_or_else(|| SecretsError::NotFound(format!("{scope}/{name}")))?;
        let aad = secret_aad(scope, name, entry.version)?;
        Ok(guard.master_key.open(aad.as_bytes(), &entry.ciphertext)?)
    }

    /// Deletes the secret stored at `(scope, name)`.
    pub fn delete_secret(&self, scope: &str, name: &str) -> Result<(), SecretsError> {
        validate_aad_segment(scope, "secret scope")?;
        validate_aad_segment(name, "secret name")?;

        let mut guard = self.inner.write().map_err(|_| SecretsError::LockPoisoned)?;
        let key = (scope.to_owned(), name.to_owned());
        let removed = guard
            .entries
            .remove(&key)
            .ok_or_else(|| SecretsError::NotFound(format!("{scope}/{name}")))?;
        let mut ciphertext = removed.ciphertext;
        wipe_bytes(&mut ciphertext);
        Ok(())
    }

    /// Returns metadata for all stored secrets without exposing ciphertext or plaintext.
    pub fn list_metadata(&self) -> Vec<SecretMetadata> {
        let guard = self.inner.read().unwrap_or_else(|e| e.into_inner());
        guard
            .entries
            .values()
            .map(EncryptedEntry::metadata)
            .collect()
    }

    /// Re-encrypts every stored entry under `new_key` atomically.
    ///
    /// If decrypting or re-encrypting any entry fails, the existing master key
    /// and all stored entries remain unchanged.
    pub fn rotate_master_key(&self, new_key: SealKey) -> Result<usize, SecretsError> {
        let mut guard = self.inner.write().map_err(|_| SecretsError::LockPoisoned)?;
        let mut rotated = BTreeMap::new();
        for ((scope, name), entry) in &guard.entries {
            let aad = secret_aad(scope, name, entry.version)?;
            let mut plaintext = guard.master_key.open(aad.as_bytes(), &entry.ciphertext)?;
            let seal_result = new_key.seal(aad.as_bytes(), &plaintext);
            wipe_bytes(&mut plaintext);
            let new_ciphertext = seal_result?;

            rotated.insert(
                (scope.clone(), name.clone()),
                EncryptedEntry {
                    scope: entry.scope.clone(),
                    name: entry.name.clone(),
                    version: entry.version,
                    ciphertext: new_ciphertext,
                    created_unix: entry.created_unix,
                    updated_unix: entry.updated_unix,
                },
            );
        }

        let count = rotated.len();
        guard.master_key = new_key;
        guard.entries = rotated;
        Ok(count)
    }

    #[cfg(test)]
    pub(super) fn raw_ciphertext_for_test(&self, scope: &str, name: &str) -> Vec<u8> {
        let guard = self.inner.read().expect("vault read lock");
        guard
            .entries
            .get(&(scope.to_owned(), name.to_owned()))
            .expect("entry exists")
            .ciphertext
            .clone()
    }

    #[cfg(test)]
    pub(super) fn overwrite_raw_for_test(
        &self,
        scope: &str,
        name: &str,
        version: i64,
        ciphertext: Vec<u8>,
    ) {
        let mut guard = self.inner.write().expect("vault write lock");
        guard.entries.insert(
            (scope.to_owned(), name.to_owned()),
            EncryptedEntry {
                scope: scope.to_owned(),
                name: name.to_owned(),
                version,
                ciphertext,
                created_unix: 0,
                updated_unix: 0,
            },
        );
    }
}
