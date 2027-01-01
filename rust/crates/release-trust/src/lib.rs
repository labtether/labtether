//! Which agent programs LabTether released, proven with a signature.
//!
//! A release has a file `agent-manifest.json` that lists each agent and each helper for Remote
//! View with its system, processor, size and SHA-256, and a file `agent-manifest.json.sig` with one signature per key.
//! Agents have the public keys built in ([`TrustedKeys::built_in`]) and accept nothing that is
//! not listed in a signed manifest. The Hub only passes the files on, so whoever takes over a
//! Hub or a proxy still cannot make a device run another program.
//!
//! Each key is a pair: Ed25519 and the post-quantum ML-DSA-65. Both signatures must be right.

#![forbid(unsafe_code)]

mod keys;
mod manifest;
#[cfg(feature = "signing")]
pub mod release_files;
#[cfg(feature = "signing")]
pub mod signing;
mod verify;
mod version;

pub use keys::{KEY_PREFIX, TrustedKey, TrustedKeys};
pub use manifest::{
    AgentFile, AgentManifest, Kind, MAX_MANIFEST_BYTES, MAX_PROGRAM_BYTES, SHA256_HEX_LEN, System,
    this_arch,
};
pub use verify::{KeySignature, MAX_SIGNATURE_BYTES, SignatureFile, SignedRelease, verify};
pub use version::{is_newer, parse_version, plain_version};

/// Name of the list of programs in a release.
pub const MANIFEST_NAME: &str = "agent-manifest.json";
/// Name of the file with its signatures.
pub const SIGNATURE_NAME: &str = "agent-manifest.json.sig";

/// Why a release is not accepted. Each text is for the person.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TrustError {
    #[error("This build has no LabTether release key, so it cannot check updates.")]
    NoKey,
    #[error("The release keys in this build are damaged, so it cannot check updates.")]
    DamagedKeys,
    #[error("The release has no signature of LabTether.")]
    NotSigned,
    #[error("The signature of the release is not valid.")]
    BadSignature,
    #[error("The release is damaged: {0}.")]
    Damaged(&'static str),
    #[error("Release {version} has no agent for {system} on {arch}.")]
    NoProgram {
        version: String,
        system: String,
        arch: String,
    },
}

#[cfg(all(test, feature = "signing"))]
mod tests;
