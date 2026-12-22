//! The key that encrypts secrets before they go into the database.

use std::fmt;
use std::sync::{Arc, PoisonError, RwLock};

use data_encoding::BASE64;
use labtether_hub_core::secrets::secret_aad;
use labtether_pq_crypto::SealKey;

pub const VARIABLE: &str = "LABTETHER_ENCRYPTION_KEY";
/// Marks an encrypted value in a text column that older versions filled unencrypted.
const SEALED_TEXT: &str = "sealed:v1:";

/// The Hub's key, shared by everything that keeps secrets in the database.
#[derive(Debug, Clone, Default)]
pub struct KeySlot(Arc<RwLock<DataKey>>);

impl KeySlot {
    pub fn get(&self) -> DataKey {
        let key = self.0.read().unwrap_or_else(PoisonError::into_inner);
        key.clone()
    }

    pub fn set(&self, key: DataKey) {
        *self.0.write().unwrap_or_else(PoisonError::into_inner) = key;
    }
}

/// 32 random bytes in base64, as in LabTether 2.x.
#[derive(Clone, Default)]
pub enum DataKey {
    #[default]
    Missing,
    Invalid,
    Ready(Arc<SealKey>),
}

impl fmt::Debug for DataKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Missing => "Missing",
            Self::Invalid => "Invalid",
            Self::Ready(_) => "Ready",
        })
    }
}

impl DataKey {
    pub fn parse(text: &str) -> Self {
        let text = text.trim();
        if text.is_empty() {
            return Self::Missing;
        }
        let bytes = BASE64.decode(text.as_bytes()).ok();
        let bytes: Option<[u8; 32]> = bytes.and_then(|bytes| bytes.try_into().ok());
        match bytes.map(SealKey::from_bytes) {
            Some(Ok(key)) => Self::Ready(Arc::new(key)),
            _ => Self::Invalid,
        }
    }

    /// Encrypts `secret` for one place in `encrypted_secrets`. `Err` says what to do.
    pub fn seal(&self, scope: &str, name: &str, secret: &str) -> Result<Vec<u8>, String> {
        let key = match self {
            Self::Ready(key) => key,
            Self::Missing => {
                return Err(format!(
                    "This Hub has no encryption key, so it cannot keep passwords, tokens and other secrets. Set {VARIABLE} to the old key, or to the output of \"openssl rand -base64 32\" if there was none, and restart the Hub."
                ));
            }
            Self::Invalid => {
                return Err(
                    "The Hub's encryption key is not 32 bytes in base64. Correct it and restart the Hub."
                        .to_owned(),
                );
            }
        };
        let place = secret_aad(scope, name, 1).map_err(|err| err.to_string())?;
        key.seal(place.as_bytes(), secret.as_bytes())
            .map_err(|err| err.to_string())
    }

    /// Returns `None` when this key did not encrypt the secret for this place.
    pub fn open(&self, scope: &str, name: &str, sealed: &[u8]) -> Option<String> {
        let Self::Ready(key) = self else { return None };
        let place = secret_aad(scope, name, 1).ok()?;
        String::from_utf8(key.open(place.as_bytes(), sealed).ok()?).ok()
    }

    /// Encrypts `secret` like [`Self::seal`], for a text column.
    pub fn seal_text(&self, scope: &str, name: &str, secret: &str) -> Result<String, String> {
        let sealed = self.seal(scope, name, secret)?;
        Ok(format!("{SEALED_TEXT}{}", BASE64.encode(&sealed)))
    }

    /// Opens what [`Self::seal_text`] returned.
    pub fn open_text(&self, scope: &str, name: &str, stored: &str) -> Option<String> {
        let sealed = stored.strip_prefix(SEALED_TEXT)?;
        self.open(scope, name, &BASE64.decode(sealed.as_bytes()).ok()?)
    }
}

/// Whether a text column holds an encrypted value, and not one from an older version.
pub fn is_sealed_text(stored: &str) -> bool {
    stored.starts_with(SEALED_TEXT)
}

#[cfg(test)]
mod tests {
    use super::DataKey;

    /// Risk: a secret is stored readable, or can be read with another key or in another place.
    #[test]
    fn only_the_same_key_opens_a_secret_in_its_place() {
        let key = DataKey::parse(&data_encoding::BASE64.encode(&[7; 32]));
        let sealed = key.seal("docker-host", "docker01", "client key").unwrap();
        assert!(!sealed.windows(10).any(|part| part == b"client key"));
        assert_eq!(
            key.open("docker-host", "docker01", &sealed).as_deref(),
            Some("client key")
        );
        assert_eq!(key.open("docker-host", "docker02", &sealed), None);
        let other = DataKey::parse(&data_encoding::BASE64.encode(&[8; 32]));
        assert_eq!(other.open("docker-host", "docker01", &sealed), None);
        for unusable in ["", "too short", "AAAA"] {
            assert!(
                DataKey::parse(unusable)
                    .seal("docker-host", "docker01", "client key")
                    .is_err()
            );
        }
    }
}
