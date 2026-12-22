//! Checks the signature of a release.

use data_encoding::BASE64;
use serde::{Deserialize, Serialize};

use crate::{AgentManifest, MAX_MANIFEST_BYTES, TrustError, TrustedKeys};

/// Largest signature file that is read.
pub const MAX_SIGNATURE_BYTES: usize = 64 * 1024;
const MAX_SIGNATURES: usize = 8;
/// Goes in front of the signed bytes, so that a signature made for something else with the same
/// key never counts here.
const PURPOSE: &[u8] = b"LabTether agent release v1\0";

/// The contents of `agent-manifest.json.sig`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignatureFile {
    pub signatures: Vec<KeySignature>,
}

/// What one key signed. While a key is replaced a release has two of these.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeySignature {
    pub key: String,
    pub ed25519: String,
    pub ml_dsa_65: String,
}

/// A manifest with a valid signature, and the bytes that were signed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignedRelease {
    pub manifest: AgentManifest,
    pub manifest_bytes: Vec<u8>,
    pub signature_bytes: Vec<u8>,
    /// The key that signed it.
    pub key_id: String,
}

pub(crate) fn message(manifest: &[u8]) -> Vec<u8> {
    [PURPOSE, manifest].concat()
}

/// Accepts `manifest` when one of `keys` signed it. Nothing in it is read before that.
pub fn verify(
    manifest: &[u8],
    signature: &[u8],
    keys: &TrustedKeys,
) -> Result<SignedRelease, TrustError> {
    if manifest.len() > MAX_MANIFEST_BYTES {
        return Err(TrustError::Damaged("its list of programs is too long"));
    }
    if signature.len() > MAX_SIGNATURE_BYTES {
        return Err(TrustError::BadSignature);
    }
    let file: SignatureFile =
        serde_json::from_slice(signature).map_err(|_| TrustError::BadSignature)?;
    if file.signatures.len() > MAX_SIGNATURES {
        return Err(TrustError::BadSignature);
    }
    let message = message(manifest);
    let mut known = false;
    for entry in &file.signatures {
        let Some(key) = keys.iter().find(|key| key.id() == entry.key) else {
            continue;
        };
        known = true;
        let decode = |text: &str| BASE64.decode(text.as_bytes()).unwrap_or_default();
        if key.accepts(&message, &decode(&entry.ed25519), &decode(&entry.ml_dsa_65)) {
            return Ok(SignedRelease {
                manifest: AgentManifest::from_json(manifest)?,
                manifest_bytes: manifest.to_vec(),
                signature_bytes: signature.to_vec(),
                key_id: entry.key.clone(),
            });
        }
    }
    Err(if known {
        TrustError::BadSignature
    } else {
        TrustError::NotSigned
    })
}
