//! What a device proves itself with: an enrollment token the first time, then
//! the credential the Hub gives it for good.
//!
//! The credential is saved before it is used, and the token is deleted only
//! after the Hub has accepted the credential, so an interrupted change always
//! leaves one of the two that works.

use std::fmt;
use std::io;
use std::path::{Path, PathBuf};

use labtether_agent_config::files::{MAX_SECRET_FILE_BYTES, read_bounded, read_trimmed};
use serde::{Deserialize, Serialize};

use crate::fsutil;

/// A secret in a frame; never shown when the frame is logged.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Secret(String);

impl Secret {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[redacted]")
    }
}

/// The credential file. The id is kept with it: the credential works only
/// for that id, also after the host name changes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Stored {
    asset_id: String,
    credential: Secret,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Using {
    Token,
    Credential,
}

/// What the loop does after the Hub refused a secret.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum AfterRefusal {
    TryOther,
    /// Nothing else to try until someone changes the settings.
    Wait,
}

/// The secrets this device has, and which one it uses now.
#[derive(Clone, Debug)]
pub struct DeviceAccess {
    token: Secret,
    token_file: Option<PathBuf>,
    credential_file: Option<PathBuf>,
    stored: Option<Stored>,
    using: Using,
}

impl DeviceAccess {
    /// Only a token, and nothing is saved.
    pub fn token_only(token: impl Into<String>) -> Self {
        Self {
            token: Secret::new(token),
            token_file: None,
            credential_file: None,
            stored: None,
            using: Using::Token,
        }
    }

    /// `token` may be empty when a credential is saved. `token_file` is where
    /// the token came from, if it was a file. `asset_id` is the id named in
    /// the settings; a credential for another id is left alone.
    pub fn load(
        token: impl Into<String>,
        token_file: Option<PathBuf>,
        credential_file: PathBuf,
        asset_id: Option<&str>,
    ) -> Result<Self, String> {
        let stored = read_stored(&credential_file)?
            .filter(|stored| asset_id.is_none_or(|id| id == stored.asset_id));
        Ok(Self {
            token: Secret::new(token),
            token_file,
            credential_file: Some(credential_file),
            using: if stored.is_some() {
                Using::Credential
            } else {
                Using::Token
            },
            stored,
        })
    }

    /// True when there is nothing to connect with.
    pub fn is_empty(&self) -> bool {
        self.token.expose().is_empty() && self.stored.is_none()
    }

    /// The id the saved credential belongs to.
    pub fn asset_id(&self) -> Option<&str> {
        self.stored.as_ref().map(|stored| stored.asset_id.as_str())
    }

    /// The secret for the next connection.
    pub fn secret(&self) -> &str {
        match (&self.stored, self.using) {
            (Some(stored), Using::Credential) => stored.credential.expose(),
            _ => self.token.expose(),
        }
    }

    pub(super) fn refused(&mut self) -> AfterRefusal {
        let has_token = !self.token.expose().is_empty();
        match self.using {
            Using::Credential if has_token => {
                self.using = Using::Token;
                AfterRefusal::TryOther
            }
            Using::Credential => AfterRefusal::Wait,
            Using::Token => {
                if self.stored.is_some() {
                    self.using = Using::Credential;
                }
                AfterRefusal::Wait
            }
        }
    }

    /// Saves the credential the Hub sent on this connection. `Ok(false)`:
    /// this connection does not take one.
    pub(super) fn save(&mut self, asset_id: &str, credential: Secret) -> io::Result<bool> {
        let Some(path) = &self.credential_file else {
            return Ok(false);
        };
        let usable = |text: &str| !text.is_empty() && text.bytes().all(|b| b.is_ascii_graphic());
        if self.using != Using::Token || !usable(asset_id) || !usable(credential.expose()) {
            return Ok(false);
        }
        let stored = Stored {
            asset_id: asset_id.to_owned(),
            credential,
        };
        let bytes = serde_json::to_vec(&stored).map_err(io::Error::other)?;
        fsutil::write_atomic(path, &bytes, fsutil::PRIVATE)?;
        self.stored = Some(stored);
        self.using = Using::Credential;
        Ok(true)
    }

    /// The Hub accepted this connection. With the credential, the token and
    /// the credential it replaced have no use any more.
    pub(super) fn accepted(&mut self) {
        if self.using != Using::Credential {
            return;
        }
        let Some(token_file) = &self.token_file else {
            return;
        };
        // Another token in the file was put there since: it is not ours.
        match read_trimmed(token_file, MAX_SECRET_FILE_BYTES) {
            Ok(token) if token == self.token.expose() => {}
            _ => return,
        }
        let old = self.credential_file.as_deref().map(set_aside_path);
        for path in std::iter::once(token_file).chain(&old) {
            if let Err(err) = fsutil::remove_if_present(path) {
                log::info!("could not delete {}: {err}", path.display());
            }
        }
        self.token_file = None;
        self.token = Secret::new("");
    }
}

/// Where the credential goes while a new token is tried.
pub fn set_aside_path(credential_file: &Path) -> PathBuf {
    let mut name = credential_file.as_os_str().to_owned();
    name.push(".old");
    PathBuf::from(name)
}

/// Makes the next start use a new token instead of the saved credential.
pub fn set_aside(credential_file: &Path) -> io::Result<()> {
    match std::fs::rename(credential_file, set_aside_path(credential_file)) {
        Err(err) if err.kind() != io::ErrorKind::NotFound => Err(err),
        _ => Ok(()),
    }
}

fn read_stored(path: &Path) -> Result<Option<Stored>, String> {
    match read_bounded(path, MAX_SECRET_FILE_BYTES) {
        Ok(bytes) => match serde_json::from_slice(&bytes) {
            Ok(stored) => Ok(Some(stored)),
            // Without the parser's text: it can quote the file.
            Err(_) => {
                log::warn!("{} is damaged and is not used", path.display());
                Ok(None)
            }
        },
        Err(_) if !path.exists() => Ok(None),
        Err(err) => Err(format!("cannot read {}: {err}", path.display())),
    }
}
