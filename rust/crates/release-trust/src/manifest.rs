//! The list of agent programs in a release.
//!
//! Agents stay installed for years and read the lists of later releases. So an agent leaves out
//! a file whose kind, system or processor it does not know, and fields that it does not know.
//! A change that an older agent must not overlook needs another `schema`, which it refuses.

use std::fmt;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{TrustError, parse_version, plain_version};

/// Largest manifest that is read.
pub const MAX_MANIFEST_BYTES: usize = 64 * 1024;
/// Largest agent program that is accepted.
pub const MAX_PROGRAM_BYTES: u64 = 256 * 1024 * 1024;
pub const SHA256_HEX_LEN: usize = 64;

const SCHEMA: u32 = 1;
const PRODUCT: &str = "labtether-agent";
/// Also counts the files that this version does not know.
const MAX_FILES: usize = 128;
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

/// What a program of a release is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Kind {
    Agent,
    /// Shows the screen for Remote View. It is beside the agent only where somebody wanted it.
    ScreenHelper,
    /// The app in the menu bar, the tray or the top bar. On macOS it is a packed `.app`.
    App,
}

/// One program of a release.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentFile {
    pub kind: Kind,
    pub system: System,
    /// `amd64`, `arm64` or `universal`.
    pub arch: String,
    pub name: String,
    pub size: u64,
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AgentManifest {
    schema: u32,
    product: String,
    /// Without a leading `v`.
    version: String,
    files: Vec<AgentFile>,
}

/// A list as it arrives, perhaps from a later version of LabTether.
#[derive(Deserialize)]
struct Received {
    schema: u32,
    product: String,
    version: String,
    files: Vec<Value>,
}

/// Whether this version can use the entry at all.
fn is_known(entry: &Value) -> bool {
    fn knows<T: serde::de::DeserializeOwned>(word: Option<&Value>) -> bool {
        // Something that is not a word is damaged, and not new.
        word.is_none_or(|word| !word.is_string() || T::deserialize(word).is_ok())
    }
    knows::<Kind>(entry.get("kind"))
        && knows::<System>(entry.get("system"))
        && entry
            .get("arch")
            .and_then(Value::as_str)
            .is_none_or(is_arch)
}

fn is_arch(word: &str) -> bool {
    matches!(word, "amd64" | "arm64" | UNIVERSAL)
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

    /// The agent for a system and a processor such as `x86_64` or `amd64`.
    pub fn agent_for(&self, system: System, arch: &str) -> Result<&AgentFile, TrustError> {
        self.find(Kind::Agent, system, arch)
            .ok_or_else(|| TrustError::NoProgram {
                version: self.version.clone(),
                system: system.to_string(),
                arch: release_arch(arch.trim()).to_owned(),
            })
    }

    /// The program of that kind, when the release has one for this system and processor.
    pub fn find(&self, kind: Kind, system: System, arch: &str) -> Option<&AgentFile> {
        let arch = release_arch(arch.trim());
        self.files.iter().find(|file| {
            (file.kind, file.system) == (kind, system)
                && (file.arch == arch || file.arch == UNIVERSAL)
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
        let unreadable = |_| TrustError::Damaged("its list of programs is not readable");
        let received: Received = serde_json::from_slice(bytes).map_err(unreadable)?;
        if received.files.len() > MAX_FILES {
            return Err(TrustError::Damaged("its number of programs is wrong"));
        }
        let files = received.files.into_iter().filter(is_known);
        let files = files.map(serde_json::from_value).collect::<Result<_, _>>();
        let manifest = Self {
            schema: received.schema,
            product: received.product,
            version: received.version,
            files: files.map_err(unreadable)?,
        };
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
            if !is_file_name(&file.name) || !is_arch(&file.arch) {
                return bad("one of its programs has a wrong name");
            }
            if file.size == 0 || file.size > MAX_PROGRAM_BYTES || !is_sha256(&file.sha256) {
                return bad("one of its programs has a wrong size or checksum");
            }
            let same = |other: &AgentFile| {
                let place = |file: &AgentFile| (file.kind, file.system, file.arch.clone());
                other.name == file.name || place(other) == place(file)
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
