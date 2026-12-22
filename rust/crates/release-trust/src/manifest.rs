//! The list of agent programs in a release.

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::{TrustError, parse_version, plain_version};

/// Largest manifest that is read.
pub const MAX_MANIFEST_BYTES: usize = 64 * 1024;
/// Largest agent program that is accepted.
pub const MAX_PROGRAM_BYTES: u64 = 256 * 1024 * 1024;
pub const SHA256_HEX_LEN: usize = 64;

const SCHEMA: u32 = 1;
const PRODUCT: &str = "labtether-agent";
const MAX_FILES: usize = 32;
const MAX_NAME_BYTES: usize = 128;
/// Runs on both processors of a Mac.
const UNIVERSAL: &str = "universal";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum System {
    Linux,
    MacOs,
    Windows,
}

impl System {
    /// The system this program was built for.
    pub fn this() -> Option<Self> {
        Self::parse(std::env::consts::OS)
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "linux" => Some(Self::Linux),
            "macos" | "darwin" => Some(Self::MacOs),
            "windows" => Some(Self::Windows),
            _ => None,
        }
    }
}

impl fmt::Display for System {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Linux => "Linux",
            Self::MacOs => "macOS",
            Self::Windows => "Windows",
        })
    }
}

/// The processor this program was built for, named as in a release.
pub fn this_arch() -> &'static str {
    release_arch(std::env::consts::ARCH)
}

fn release_arch(raw: &str) -> &str {
    match raw {
        "x86_64" => "amd64",
        "aarch64" => "arm64",
        other => other,
    }
}

/// One agent program of a release.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentFile {
    pub system: System,
    /// `amd64`, `arm64` or `universal`.
    pub arch: String,
    pub name: String,
    pub size: u64,
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentManifest {
    schema: u32,
    product: String,
    /// Without a leading `v`.
    version: String,
    files: Vec<AgentFile>,
}

impl AgentManifest {
    pub fn new(version: &str, files: Vec<AgentFile>) -> Result<Self, TrustError> {
        let manifest = Self {
            schema: SCHEMA,
            product: PRODUCT.to_owned(),
            version: plain_version(version).to_owned(),
            files,
        };
        manifest.check()?;
        Ok(manifest)
    }

    pub fn version(&self) -> &str {
        &self.version
    }

    pub fn files(&self) -> &[AgentFile] {
        &self.files
    }

    /// The program for a system and a processor such as `x86_64` or `amd64`.
    pub fn file_for(&self, system: System, arch: &str) -> Result<&AgentFile, TrustError> {
        let arch = release_arch(arch.trim());
        self.files
            .iter()
            .find(|file| file.system == system && (file.arch == arch || file.arch == UNIVERSAL))
            .ok_or_else(|| TrustError::NoProgram {
                version: self.version.clone(),
                system: system.to_string(),
                arch: arch.to_owned(),
            })
    }

    pub fn to_json(&self) -> Vec<u8> {
        let mut json = serde_json::to_vec_pretty(self).expect("a manifest is plain JSON");
        json.push(b'\n');
        json
    }

    /// Reads a manifest. Only [`crate::verify`] calls it with bytes from elsewhere, after it
    /// checked their signature.
    pub(crate) fn from_json(bytes: &[u8]) -> Result<Self, TrustError> {
        if bytes.len() > MAX_MANIFEST_BYTES {
            return Err(TrustError::Damaged("its list of programs is too long"));
        }
        let manifest: Self = serde_json::from_slice(bytes)
            .map_err(|_| TrustError::Damaged("its list of programs is not readable"))?;
        manifest.check()?;
        Ok(manifest)
    }

    fn check(&self) -> Result<(), TrustError> {
        let bad = |what| Err(TrustError::Damaged(what));
        if self.schema != SCHEMA || self.product != PRODUCT {
            return bad("it is not for this agent");
        }
        if parse_version(&self.version).is_none() || self.version.starts_with('v') {
            return bad("its version is not readable");
        }
        if self.files.is_empty() || self.files.len() > MAX_FILES {
            return bad("its number of programs is wrong");
        }
        for (index, file) in self.files.iter().enumerate() {
            if !is_file_name(&file.name) || !matches!(&*file.arch, "amd64" | "arm64" | UNIVERSAL) {
                return bad("one of its programs has a wrong name");
            }
            if file.size == 0 || file.size > MAX_PROGRAM_BYTES || !is_sha256(&file.sha256) {
                return bad("one of its programs has a wrong size or checksum");
            }
            let same = |other: &AgentFile| {
                other.name == file.name || (other.system == file.system && other.arch == file.arch)
            };
            if self.files[..index].iter().any(same) {
                return bad("it lists a program twice");
            }
        }
        Ok(())
    }
}

/// A plain name, so that it never leads to another folder or address.
fn is_file_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_NAME_BYTES
        && !name.starts_with(['.', '-'])
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

fn is_sha256(text: &str) -> bool {
    text.len() == SHA256_HEX_LEN
        && text
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
