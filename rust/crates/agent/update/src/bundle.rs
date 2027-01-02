//! The app of the agent on macOS. It is a folder with a signature over all of its files, so
//! nobody writes into it: the whole folder changes places with the one that an update brought.
//! That is one step on the disk, and after it the other folder holds the earlier app.

use std::path::{Path, PathBuf};

use crate::swap::Installed;
use crate::{Layout, Record, disk};

/// The signature over the whole app is in this file, so its checksum names the app.
const PROGRAM: &str = "Contents/MacOS/labtether-agent-app";

pub fn program_in(bundle: &Path) -> PathBuf {
    bundle.join(PROGRAM)
}

#[derive(Debug, Clone)]
pub struct Bundle {
    place: PathBuf,
    /// Holds the new app before the exchange and the earlier one after it.
    other: PathBuf,
    new_sha256: String,
    old_sha256: String,
}

impl Bundle {
    /// `None` on a device without the app.
    pub fn of(layout: &Layout, record: &Record) -> Option<Self> {
        let app = record.app.as_ref()?;
        Some(Self {
            place: layout.app(),
            other: layout.other_app(),
            new_sha256: app.new_sha256.clone(),
            old_sha256: app.old_sha256.clone(),
        })
    }

    fn what_is_in(&self, bundle: &Path) -> Installed {
        match disk::sha256_of(&program_in(bundle)) {
            Ok(sha256) if sha256 == self.new_sha256 => Installed::New,
            Ok(sha256) if sha256 == self.old_sha256 => Installed::Old,
            Ok(_) => Installed::Other,
            Err(_) => Installed::Missing,
        }
    }

    /// An app that a person replaced or removed meanwhile is theirs, and needs nothing.
    pub fn is_complete(&self) -> bool {
        self.what_is_in(&self.place) != Installed::Old
            || self.what_is_in(&self.other) == Installed::New
    }

    pub fn bring_in(&self) -> Result<(), String> {
        self.exchange_if(Installed::Old, Installed::New)
    }

    pub fn put_back(&self) -> Result<(), String> {
        self.exchange_if(Installed::New, Installed::Old)
    }

    fn exchange_if(&self, here: Installed, there: Installed) -> Result<(), String> {
        if self.what_is_in(&self.place) != here || self.what_is_in(&self.other) != there {
            return Ok(());
        }
        disk::exchange(&self.other, &self.place).map_err(|err| disk::explain(&err, &self.place))
    }

    pub fn has_files(&self) -> bool {
        self.other.exists()
    }
}
