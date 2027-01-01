//! The programs that one update replaces: the agent, and its helper for Remote View where it is
//! installed. Both always have the same version when the agent starts.

use std::path::PathBuf;

use crate::{Layout, Record, disk};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Installed {
    New,
    Old,
    /// Somebody put another one there.
    Other,
    Missing,
}

/// One program of an update.
#[derive(Debug, Clone)]
pub struct Swap {
    program: PathBuf,
    new: PathBuf,
    previous: PathBuf,
    folder: PathBuf,
    new_sha256: String,
    old_sha256: String,
}

impl Swap {
    pub fn agent(layout: &Layout, record: &Record) -> Self {
        Self {
            program: layout.program().to_owned(),
            new: layout.new_program(),
            previous: layout.previous(),
            folder: layout.folder().to_owned(),
            new_sha256: record.new_sha256.clone(),
            old_sha256: record.old_sha256.clone(),
        }
    }

    /// `None` on a device without the helper.
    pub fn helper(layout: &Layout, record: &Record) -> Option<Self> {
        let helper = record.helper.as_ref()?;
        Some(Self {
            program: layout.helper(),
            new: layout.new_helper(),
            previous: layout.previous_helper(),
            folder: layout.folder().to_owned(),
            new_sha256: helper.new_sha256.clone(),
            old_sha256: helper.old_sha256.clone(),
        })
    }

    pub fn installed(&self) -> Installed {
        match disk::sha256_of(&self.program) {
            Ok(sha256) if sha256 == self.new_sha256 => Installed::New,
            Ok(sha256) if sha256 == self.old_sha256 => Installed::Old,
            Ok(_) => Installed::Other,
            Err(_) => Installed::Missing,
        }
    }

    /// Whether the new program is in its place, or complete beside it.
    pub fn is_complete(&self) -> bool {
        self.installed() == Installed::New
            || disk::sha256_of(&self.new).is_ok_and(|sha256| sha256 == self.new_sha256)
    }

    pub fn bring_in(&self) -> Result<(), String> {
        if self.installed() == Installed::New {
            return Ok(());
        }
        disk::swap_program(&self.new, &self.program, &self.folder)
            .map_err(|err| disk::explain(&err, &self.program))
    }

    /// Makes sure that [`Self::put_back`] only has to rename a file.
    pub fn prepare_back(&self) -> Result<(), String> {
        if matches!(self.installed(), Installed::Old | Installed::Other) {
            return Ok(());
        }
        if disk::sha256_of(&self.previous).is_ok_and(|sha256| sha256 == self.old_sha256) {
            return Ok(());
        }
        Err(format!("{} is damaged.", self.previous.display()))
    }

    /// Puts the earlier program in its place, unless somebody put another one there.
    pub fn put_back(&self) -> Result<(), String> {
        if matches!(self.installed(), Installed::Old | Installed::Other) {
            return Ok(());
        }
        disk::swap_program(&self.previous, &self.program, &self.folder)
            .map_err(|err| disk::explain(&err, &self.program))
    }
}
