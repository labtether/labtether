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

/// The app in the tray or the top bar. It is there only where somebody installed it.
const APP: &str = if cfg!(windows) {
    "labtether-agent-app.exe"
} else {
    "labtether-agent-app"
};
const PREVIOUS_APP: &str = if cfg!(windows) {
    "previous-app.exe"
} else {
    "previous-app"
};
const NEW_APP: &str = if cfg!(windows) {
    "new-app.exe"
} else {
    "new-app"
};
/// The app in the menu bar.
const MAC_APP: &str = "/Applications/LabTether Agent.app";
const OTHER_APP: &str = "other.app";

/// The paths of one installed agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Layout {
    program: PathBuf,
    folder: PathBuf,
    /// Where the app is, or would be, when it is a folder of macOS. Otherwise it is a program
    /// beside the agent.
    bundle: Option<PathBuf>,
}

fn bundle() -> Option<PathBuf> {
    cfg!(target_os = "macos").then(|| PathBuf::from(MAC_APP))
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
            bundle: bundle(),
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
                bundle: bundle(),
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

    /// Where the app is, or would be.
    pub fn app(&self) -> PathBuf {
        let beside = || self.program.with_file_name(APP);
        self.bundle.clone().unwrap_or_else(beside)
    }

    pub fn app_is_bundle(&self) -> bool {
        self.bundle.is_some()
    }

    /// Links do not count: somebody put them there, and not an installer.
    pub fn has_app(&self) -> bool {
        let is_there = |path: &Path| path.symlink_metadata();
        match &self.bundle {
            Some(app) => {
                is_there(app).is_ok_and(|it| it.is_dir())
                    && crate::bundle::program_in(app).is_file()
            }
            None => is_there(&self.app()).is_ok_and(|it| it.is_file()),
        }
    }

    pub fn previous_app(&self) -> PathBuf {
        self.folder.join(PREVIOUS_APP)
    }

    pub fn new_app(&self) -> PathBuf {
        self.folder.join(NEW_APP)
    }

    /// The folder that changes places with the app of macOS.
    pub fn other_app(&self) -> PathBuf {
        self.folder.join(OTHER_APP)
    }

    /// An app like on macOS, in a folder of the test.
    #[cfg(test)]
    pub fn with_bundle(mut self, bundle: Option<PathBuf>) -> Self {
        self.bundle = bundle;
        self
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
