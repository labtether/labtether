//! The programs that one update replaces: the agent, and its helper for Remote View and its app
//! where they are installed. All have the same version when the agent starts.

use std::io::{self, ErrorKind};
use std::path::PathBuf;

use crate::bundle::Bundle;
use crate::record::Checksums;
use crate::{Layout, Record, disk};

/// Windows starts the service from `previous` while an update is open, so that file has to stay
/// until the service starts from the agent's own place again.
const STARTS_FROM_PREVIOUS: bool = cfg!(windows);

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
    /// A second copy of `previous`, where that file has to stay.
    back: Option<PathBuf>,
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
            back: STARTS_FROM_PREVIOUS.then(|| layout.back()),
            folder: layout.folder().to_owned(),
            new_sha256: record.new_sha256.clone(),
            old_sha256: record.old_sha256.clone(),
        }
    }

    /// `None` on a device without the helper.
    fn helper(layout: &Layout, record: &Record) -> Option<Self> {
        let places = [
            layout.helper(),
            layout.new_helper(),
            layout.previous_helper(),
        ];
        Some(Self::beside(layout, places, record.helper.as_ref()?))
    }

    /// `None` on a device without the app, and where the app is a folder.
    fn app(layout: &Layout, record: &Record) -> Option<Self> {
        let places = [layout.app(), layout.new_app(), layout.previous_app()];
        let app = record.app.as_ref().filter(|_| !layout.app_is_bundle())?;
        Some(Self::beside(layout, places, app))
    }

    fn beside(layout: &Layout, places: [PathBuf; 3], sums: &Checksums) -> Self {
        let [program, new, previous] = places;
        Self {
            program,
            new,
            previous,
            back: None,
            folder: layout.folder().to_owned(),
            new_sha256: sums.new_sha256.clone(),
            old_sha256: sums.old_sha256.clone(),
        }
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
        let is_whole = |path| disk::sha256_of(path).is_ok_and(|sha256| sha256 == self.old_sha256);
        if !is_whole(&self.previous) {
            return Err(format!("{} is damaged.", self.previous.display()));
        }
        let Some(back) = &self.back else {
            return Ok(());
        };
        self.copy_back(back)
            .map_err(|err| disk::explain(&err, back))
    }

    fn copy_back(&self, back: &std::path::Path) -> io::Result<()> {
        match disk::copy_program(&self.previous, back) {
            Err(err) if err.kind() == ErrorKind::StorageFull => {}
            done => return done,
        }
        // The new program makes room for the earlier one. The service does not start from there.
        disk::remove(back)?;
        disk::remove(&self.program)?;
        disk::copy_program(&self.previous, back)
    }

    /// Puts the earlier program in its place, unless somebody put another one there.
    pub fn put_back(&self) -> Result<(), String> {
        if matches!(self.installed(), Installed::Old | Installed::Other) {
            return Ok(());
        }
        let from = self.back.as_ref().unwrap_or(&self.previous);
        disk::swap_program(from, &self.program, &self.folder)
            .map_err(|err| disk::explain(&err, &self.program))
    }
}

/// What goes in and back together with the agent.
#[derive(Debug, Clone)]
pub enum Companion {
    Program(Swap),
    Bundle(Bundle),
}

impl Companion {
    pub fn all(layout: &Layout, record: &Record) -> Vec<Self> {
        let programs = [Swap::helper(layout, record), Swap::app(layout, record)];
        let all = programs.into_iter().flatten().map(Self::Program);
        let bundle = Bundle::of(layout, record).filter(|_| layout.app_is_bundle());
        all.chain(bundle.map(Self::Bundle)).collect()
    }

    pub fn is_complete(&self) -> bool {
        match self {
            Self::Program(swap) => swap.is_complete(),
            Self::Bundle(bundle) => bundle.is_complete(),
        }
    }

    pub fn bring_in(&self) -> Result<(), String> {
        match self {
            Self::Program(swap) => swap.bring_in(),
            Self::Bundle(bundle) => bundle.bring_in(),
        }
    }

    pub fn prepare_back(&self) -> Result<(), String> {
        match self {
            Self::Program(swap) => swap.prepare_back(),
            // Going back is the same step as the way in.
            Self::Bundle(_) => Ok(()),
        }
    }

    pub fn put_back(&self) -> Result<(), String> {
        match self {
            Self::Program(swap) => swap.put_back(),
            Self::Bundle(bundle) => bundle.put_back(),
        }
    }

    /// Whether something of the update is left for it.
    pub fn has_files(&self) -> bool {
        match self {
            Self::Program(swap) => swap.new.exists() || swap.previous.exists(),
            Self::Bundle(bundle) => bundle.has_files(),
        }
    }
}
