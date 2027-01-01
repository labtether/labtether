//! Where the program and the files of an update are.

use std::fs;
use std::path::{Path, PathBuf};

/// Beside the program, so that a rename within one disk swaps it.
const FOLDER: &str = ".labtether-update";
const PREVIOUS: &str = if cfg!(windows) {
    "previous.exe"
} else {
    "previous"
};
const NEW: &str = if cfg!(windows) { "new.exe" } else { "new" };
/// The program for Remote View. It is beside the agent only where somebody wanted it.
const HELPER: &str = if cfg!(windows) {
    "labtether-screen-helper.exe"
} else {
    "labtether-screen-helper"
};
const PREVIOUS_HELPER: &str = if cfg!(windows) {
    "previous-helper.exe"
} else {
    "previous-helper"
};
const NEW_HELPER: &str = if cfg!(windows) {
    "new-helper.exe"
} else {
    "new-helper"
};

/// The paths of one installed agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Layout {
    program: PathBuf,
    folder: PathBuf,
}

impl Layout {
    /// The layout around the program that runs now.
    pub fn of_running_program() -> Result<Self, String> {
        let program = std::env::current_exe()
            .and_then(fs::canonicalize)
            .map_err(|_| {
                "The agent's program was replaced or removed. Restart the agent.".to_owned()
            })?;
        Self::of_program(program)
    }

    pub fn of_program(program: PathBuf) -> Result<Self, String> {
        let (Some(folder), Some(_)) = (program.parent(), program.file_name()) else {
            return Err(format!("{} is not a program.", program.display()));
        };
        Ok(Self {
            folder: folder.join(FOLDER),
            program,
        })
    }

    /// The layout seen from the `previous` program, which runs as the guard. `name` is the file
    /// name of the program it guards.
    pub fn of_guard(previous: &Path, name: &str) -> Option<Self> {
        let folder = previous.parent()?;
        let plain = Path::new(name).file_name().is_some_and(|file| file == name);
        (plain && folder.file_name()? == FOLDER && previous.file_name()? == PREVIOUS).then(|| {
            Self {
                program: folder.with_file_name(name),
                folder: folder.to_owned(),
            }
        })
    }

    pub fn program(&self) -> &Path {
        &self.program
    }

    pub fn program_name(&self) -> String {
        let name = self.program.file_name().unwrap_or_default();
        name.to_string_lossy().into_owned()
    }

    /// The folder that holds the program.
    pub fn program_folder(&self) -> &Path {
        self.program.parent().unwrap_or(Path::new("/"))
    }

    pub fn folder(&self) -> &Path {
        &self.folder
    }

    pub fn previous(&self) -> PathBuf {
        self.folder.join(PREVIOUS)
    }

    pub fn new_program(&self) -> PathBuf {
        self.folder.join(NEW)
    }

    /// Where the helper is, or would be.
    pub fn helper(&self) -> PathBuf {
        self.program.with_file_name(HELPER)
    }

    pub fn has_helper(&self) -> bool {
        self.helper().is_file()
    }

    pub fn previous_helper(&self) -> PathBuf {
        self.folder.join(PREVIOUS_HELPER)
    }

    pub fn new_helper(&self) -> PathBuf {
        self.folder.join(NEW_HELPER)
    }

    /// The copy of `previous` that goes back, where `previous` itself has to stay.
    pub fn back(&self) -> PathBuf {
        self.folder.join("back.exe")
    }

    /// A download that is not complete, or a copy that is not.
    pub fn part(&self) -> PathBuf {
        self.folder.join("part")
    }

    pub fn record(&self) -> PathBuf {
        self.folder.join("update.json")
    }
}
