//! Makes keys and signs releases. Only the release job and tests use this.

use std::fmt;

use aws_lc_rs::rand;
use aws_lc_rs::signature::{Ed25519KeyPair, KeyPair, ML_DSA_65_SIGNING, PqdsaKeyPair};
use data_encoding::BASE64;

use crate::verify::message;
use crate::{KeySignature, TrustedKey};

const SECRET_PREFIX: &str = "labtether-agent-secret-v1";
const SEED_LEN: usize = 32;

/// The private half of a release key: two seeds, 32 bytes each.
pub struct ReleaseKey {
    seeds: [u8; 2 * SEED_LEN],
    ed25519: Ed25519KeyPair,
    ml_dsa_65: PqdsaKeyPair,
    public: TrustedKey,
}

impl fmt::Debug for ReleaseKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ReleaseKey({}, [private])", self.public.id())
    }
}

impl ReleaseKey {
    pub fn generate() -> Result<Self, String> {
        let mut seeds = [0; 2 * SEED_LEN];
        rand::fill(&mut seeds).map_err(|_| "This computer gives no random numbers.".to_owned())?;
        Self::from_seeds(seeds)
    }

    /// Reads what [`Self::secret`] wrote.
    pub fn parse(secret: &str) -> Result<Self, String> {
        let wrong = || "This is not a LabTether release key.".to_owned();
        let encoded = secret
            .trim()
            .strip_prefix(SECRET_PREFIX)
            .and_then(|rest| rest.strip_prefix(':'))
            .ok_or_else(wrong)?;
        let seeds = BASE64.decode(encoded.as_bytes()).map_err(|_| wrong())?;
        Self::from_seeds(seeds.try_into().map_err(|_| wrong())?)
    }

    fn from_seeds(seeds: [u8; 2 * SEED_LEN]) -> Result<Self, String> {
        let wrong = || "This release key cannot be used.".to_owned();
        let ed25519 = Ed25519KeyPair::from_seed_unchecked(&seeds[..SEED_LEN]);
        let ed25519 = ed25519.map_err(|_| wrong())?;
        let ml_dsa_65 = PqdsaKeyPair::from_seed(&ML_DSA_65_SIGNING, &seeds[SEED_LEN..]);
        let ml_dsa_65 = ml_dsa_65.map_err(|_| wrong())?;
        let public = TrustedKey::new(
            ed25519.public_key().as_ref(),
            ml_dsa_65.public_key().as_ref(),
        );
        Ok(Self {
            seeds,
            ed25519,
            ml_dsa_65,
            public: public.ok_or_else(wrong)?,
        })
    }

    /// The private key as one line. It goes to a secret store and nowhere else.
    pub fn secret(&self) -> String {
        format!("{SECRET_PREFIX}:{}", BASE64.encode(&self.seeds))
    }

    pub fn public(&self) -> &TrustedKey {
        &self.public
    }

    pub fn sign(&self, manifest: &[u8]) -> Result<KeySignature, String> {
        let message = message(manifest);
        let mut quantum = vec![0; ML_DSA_65_SIGNING.signature_len()];
        self.ml_dsa_65
            .sign(&message, &mut quantum)
            .map_err(|_| "Signing failed.".to_owned())?;
        Ok(KeySignature {
            key: self.public.id().to_owned(),
            ed25519: BASE64.encode(self.ed25519.sign(&message).as_ref()),
            ml_dsa_65: BASE64.encode(&quantum),
        })
    }
}
