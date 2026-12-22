//! The public keys that may sign a release.

use aws_lc_rs::signature::{ED25519, ML_DSA_65, UnparsedPublicKey};
use data_encoding::{BASE64, HEXLOWER};
use sha2::{Digest, Sha256};

use crate::TrustError;

/// The first word of a key's line. The release job also looks for it in the programs.
pub const KEY_PREFIX: &str = "labtether-agent-key-v1";

const ED25519_LEN: usize = 32;
const ML_DSA_65_LEN: usize = 1952;
const MAX_KEYS: usize = 8;

/// The keys in the repository. A private build or a test sets `LABTETHER_RELEASE_KEYS` while
/// it is compiled, with the same lines.
const BUILT_IN: &str = match option_env!("LABTETHER_RELEASE_KEYS") {
    Some(keys) => keys,
    None => include_str!("../trusted-keys.txt"),
};

/// One key pair's public half.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrustedKey {
    id: String,
    ed25519: Vec<u8>,
    ml_dsa_65: Vec<u8>,
}

impl TrustedKey {
    pub(crate) fn new(ed25519: &[u8], ml_dsa_65: &[u8]) -> Option<Self> {
        (ed25519.len() == ED25519_LEN && ml_dsa_65.len() == ML_DSA_65_LEN).then(|| {
            let hash = Sha256::new()
                .chain_update(ed25519)
                .chain_update(ml_dsa_65)
                .finalize();
            Self {
                id: HEXLOWER.encode(&hash[..8]),
                ed25519: ed25519.to_vec(),
                ml_dsa_65: ml_dsa_65.to_vec(),
            }
        })
    }

    /// Follows from the key itself, so two keys cannot claim the same one.
    pub fn id(&self) -> &str {
        &self.id
    }

    /// The line for `trusted-keys.txt`.
    pub fn line(&self) -> String {
        format!(
            "{KEY_PREFIX} {} {} {}",
            self.id,
            BASE64.encode(&self.ed25519),
            BASE64.encode(&self.ml_dsa_65)
        )
    }

    fn parse(line: &str) -> Option<Self> {
        let words: Vec<&str> = line.split_ascii_whitespace().collect();
        let [KEY_PREFIX, id, ed25519, ml_dsa_65] = words[..] else {
            return None;
        };
        let decode = |text: &str| BASE64.decode(text.as_bytes()).ok();
        Self::new(&decode(ed25519)?, &decode(ml_dsa_65)?).filter(|key| key.id == id)
    }

    /// Both signatures must be right: Ed25519 is proven in practice, ML-DSA-65 also holds
    /// against a quantum computer.
    pub(crate) fn accepts(&self, message: &[u8], ed25519: &[u8], ml_dsa_65: &[u8]) -> bool {
        let classic = UnparsedPublicKey::new(&ED25519, &self.ed25519).verify(message, ed25519);
        let quantum =
            UnparsedPublicKey::new(&ML_DSA_65, &self.ml_dsa_65).verify(message, ml_dsa_65);
        classic.is_ok() && quantum.is_ok()
    }
}

/// The keys a program accepts signatures of.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TrustedKeys {
    keys: Vec<TrustedKey>,
}

impl TrustedKeys {
    /// The keys built into this program.
    pub fn built_in() -> Result<Self, TrustError> {
        Self::parse(BUILT_IN)
    }

    /// Reads the lines of `trusted-keys.txt`. One bad line makes the whole list unusable, so
    /// that a damaged key is noticed and not left out in silence.
    pub fn parse(text: &str) -> Result<Self, TrustError> {
        let keys = text
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty() && !line.starts_with('#'))
            .map(TrustedKey::parse)
            .collect::<Option<Vec<_>>>()
            .ok_or(TrustError::DamagedKeys)?;
        match keys.len() {
            0 => Err(TrustError::NoKey),
            1..=MAX_KEYS => Ok(Self { keys }),
            _ => Err(TrustError::DamagedKeys),
        }
    }

    pub fn iter(&self) -> impl Iterator<Item = &TrustedKey> {
        self.keys.iter()
    }
}
