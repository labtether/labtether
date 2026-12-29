//! The Compose files that the agent keeps, each in a private folder named after its stack.

use std::fs;
use std::io::Read;
#[cfg(unix)]
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};

use labtether_agent_core::fsutil;
use labtether_protocol::MAX_STACK_TEXT_BYTES;

use crate::docker::compose::valid_project_name;
use crate::docker::compose_deploy::{
    COMPOSE_DEPLOY_FILE_NAME, ensure_private_compose_dir, write_compose_deploy_file,
};

/// No stack can have a name that starts with a dot.
const CHECK_PREFIX: &str = ".check-";

pub(super) struct StackFiles {
    root: PathBuf,
}

/// A folder that is gone when this is dropped.
pub(super) struct Temporary(PathBuf);

impl Temporary {
    pub(super) fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Temporary {
    fn drop(&mut self) {
        let _ = fs::remove_file(file_in(&self.0));
        let _ = fs::remove_dir(&self.0);
    }
}

pub(super) fn file_in(folder: &Path) -> PathBuf {
    folder.join(COMPOSE_DEPLOY_FILE_NAME)
}

fn is_file(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_file())
}

fn is_folder(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_dir())
}

impl StackFiles {
    pub(super) fn new(root: PathBuf) -> Self {
        Self { root }
    }

    /// The folder of a stack whose Compose file is here.
    pub(super) fn folder_of(&self, name: &str) -> Option<PathBuf> {
        let folder = self.root.join(name);
        let ours = valid_project_name(name) && is_folder(&folder) && is_file(&file_in(&folder));
        ours.then_some(folder)
    }

    pub(super) fn names(&self) -> Vec<String> {
        let entries = fs::read_dir(&self.root).into_iter().flatten().flatten();
        entries
            .filter_map(|entry| entry.file_name().into_string().ok())
            .filter(|name| self.folder_of(name).is_some())
            .collect()
    }

    pub(super) fn read(&self, name: &str) -> Option<String> {
        let file = fs::File::open(file_in(&self.folder_of(name)?)).ok()?;
        let mut text = String::new();
        let limit = u64::try_from(MAX_STACK_TEXT_BYTES).ok()? + 1;
        file.take(limit).read_to_string(&mut text).ok()?;
        (text.len() <= MAX_STACK_TEXT_BYTES).then_some(text)
    }

    /// Writes the Compose file of a stack and returns its folder.
    pub(super) fn write(&self, name: &str, text: &str) -> Result<PathBuf, String> {
        self.make_root()?;
        let folder = self.root.join(name);
        ensure_private_compose_dir(&folder)?;
        write_compose_deploy_file(&folder, text.as_bytes())?;
        Ok(folder)
    }

    /// Puts text where Compose can check it, away from every stack.
    pub(super) fn temporary(&self, text: &str) -> Result<Temporary, String> {
        self.make_root()?;
        let folder = fsutil::create_temp_dir(&self.root, CHECK_PREFIX);
        let folder = Temporary(folder.map_err(|err| err.to_string())?);
        write_compose_deploy_file(folder.path(), text.as_bytes())?;
        Ok(folder)
    }

    /// Removes the Compose file. Returns `false` when the folder holds more, such as data that
    /// a container wrote there.
    pub(super) fn remove(&self, name: &str) -> bool {
        let Some(folder) = self.folder_of(name) else {
            return true;
        };
        let _ = fs::remove_file(file_in(&folder));
        fs::remove_dir(&folder).is_ok()
    }

    fn make_root(&self) -> Result<(), String> {
        if let Some(parent) = self.root.parent() {
            let mut builder = fs::DirBuilder::new();
            builder.recursive(true);
            #[cfg(unix)]
            builder.mode(0o700);
            builder.create(parent).map_err(|err| err.to_string())?;
        }
        ensure_private_compose_dir(&self.root)
    }
}
