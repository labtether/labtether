//! The key that encrypts secrets before they go into the database.

use std::fmt;
use std::sync::Arc;

use data_encoding::BASE64;
use labtether_hub_core::secrets::secret_aad;
use labtether_pq_crypto::SealKey;

const VARIABLE: &str = "LABTETHER_ENCRYPTION_KEY";

/// `LABTETHER_ENCRYPTION_KEY`: 32 random bytes in base64, as in LabTether 2.x.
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
    pub fn from_env() -> Self {
        let key = Self::parse(&std::env::var(VARIABLE).unwrap_or_default());
        if matches!(key, Self::Invalid) {
            eprintln!("labtether-hub: {VARIABLE} is not used: it must be 32 bytes in base64");
        }
        key
    }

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
                    "This Hub has no encryption key, so it cannot keep a client key. Set {VARIABLE} to the output of \"openssl rand -base64 32\" and restart the Hub."
                ));
            }
            Self::Invalid => {
                return Err(format!(
                    "{VARIABLE} is not 32 bytes in base64. Correct it and restart the Hub."
                ));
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
