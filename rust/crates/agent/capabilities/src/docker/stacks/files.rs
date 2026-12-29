//! The Compose and `.env` files that the agent keeps, each in a private folder named after its stack.

use std::fs;
use std::io::Read;
#[cfg(unix)]
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};

use data_encoding::HEXLOWER;
use labtether_agent_core::fsutil;
use labtether_protocol::{
    ComposeText, MAX_STACK_ENV_BYTES, MAX_STACK_TEXT_BYTES, StackRefusal, StackReply,
};
use sha2::{Digest, Sha256};

use crate::docker::compose::valid_project_name;
use crate::docker::compose_deploy::{
    COMPOSE_DEPLOY_FILE_NAME, COMPOSE_ENV_FILE_NAME, ensure_private_compose_dir,
    remove_compose_env_file, write_compose_deploy_file, write_compose_env_file,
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
        let _ = fs::remove_file(env_file_in(&self.0));
        let _ = fs::remove_dir(&self.0);
    }
}

pub(super) fn file_in(folder: &Path) -> PathBuf {
    folder.join(COMPOSE_DEPLOY_FILE_NAME)
}

pub(super) fn env_file_in(folder: &Path) -> PathBuf {
    folder.join(COMPOSE_ENV_FILE_NAME)
}

pub(super) fn non_empty_env(env: Option<&ComposeText>) -> Option<&str> {
    env.map(|text| text.0.as_str())
        .filter(|text| !text.trim().is_empty())
}

/// Version hash covering `docker-compose.yml` and optional `.env`.
/// When `.env` is absent, stays identical to `sha256(compose)` for compatibility.
pub(super) fn version_of(compose: &str, env: Option<&str>) -> String {
    let mut hash = Sha256::new();
    hash.update(compose.as_bytes());
    if let Some(env_text) = env.filter(|text| !text.trim().is_empty()) {
        hash.update(b"\0.env\0");
        hash.update(env_text.as_bytes());
    }
    HEXLOWER.encode(&hash.finalize())
}

pub(super) fn checked_text(text: &ComposeText) -> Result<(), StackReply> {
    let invalid = |message: &str| {
        Err(StackReply::Refused {
            code: StackRefusal::Invalid,
            message: message.to_owned(),
        })
    };
    if text.0.trim().is_empty() {
        return invalid("The Compose file is empty.");
    }
    if text.0.len() > MAX_STACK_TEXT_BYTES {
        let kilobytes = MAX_STACK_TEXT_BYTES / 1024;
        return invalid(&format!(
            "The Compose file can have at most {kilobytes} KB."
        ));
    }
    if text.0.contains('\0') {
        return invalid("The Compose file is not text.");
    }
    Ok(())
}

pub(super) fn checked_env(env: Option<&ComposeText>) -> Result<(), StackReply> {
    let Some(env) = env else {
        return Ok(());
    };
    let invalid = |message: &str| {
        Err(StackReply::Refused {
            code: StackRefusal::Invalid,
            message: message.to_owned(),
        })
    };
    if env.0.len() > MAX_STACK_ENV_BYTES {
        let kilobytes = MAX_STACK_ENV_BYTES / 1024;
        return invalid(&format!("The .env file can have at most {kilobytes} KB."));
    }
    if env.0.contains('\0') {
        return invalid("The .env file is not text.");
    }
    Ok(())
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

    pub(super) fn has_env(&self, name: &str) -> bool {
        self.folder_of(name)
            .is_some_and(|folder| is_file(&env_file_in(&folder)))
    }

    pub(super) fn read(&self, name: &str) -> Option<String> {
        read_bounded(&file_in(&self.folder_of(name)?), MAX_STACK_TEXT_BYTES)
    }

    pub(super) fn read_env(&self, name: &str) -> Option<String> {
        let path = env_file_in(&self.folder_of(name)?);
        is_file(&path)
            .then(|| read_bounded(&path, MAX_STACK_ENV_BYTES))
            .flatten()
    }

    /// Writes `docker-compose.yml` and optional `.env` (`None`/empty removes `.env`).
    pub(super) fn write(
        &self,
        name: &str,
        text: &str,
        env: Option<&str>,
    ) -> Result<PathBuf, String> {
        self.make_root()?;
        let folder = self.root.join(name);
        ensure_private_compose_dir(&folder)?;
        write_compose_deploy_file(&folder, text.as_bytes())?;
        match env.filter(|value| !value.trim().is_empty()) {
            Some(env_text) => write_compose_env_file(&folder, env_text.as_bytes())?,
            None => remove_compose_env_file(&folder)?,
        }
        Ok(folder)
    }

    /// Puts text (and optional `.env`) where Compose can check it, away from every stack.
    pub(super) fn temporary(&self, text: &str, env: Option<&str>) -> Result<Temporary, String> {
        self.make_root()?;
        let folder = fsutil::create_temp_dir(&self.root, CHECK_PREFIX);
        let folder = Temporary(folder.map_err(|err| err.to_string())?);
        write_compose_deploy_file(folder.path(), text.as_bytes())?;
        if let Some(env_text) = env.filter(|value| !value.trim().is_empty()) {
            write_compose_env_file(folder.path(), env_text.as_bytes())?;
        }
        Ok(folder)
    }

    /// Removes the Compose and `.env` files. Returns `false` when the folder holds more,
    /// such as data that a container wrote there.
    pub(super) fn remove(&self, name: &str) -> bool {
        let Some(folder) = self.folder_of(name) else {
            return true;
        };
        let _ = fs::remove_file(file_in(&folder));
        let _ = fs::remove_file(env_file_in(&folder));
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

fn read_bounded(path: &Path, limit_bytes: usize) -> Option<String> {
    let file = fs::File::open(path).ok()?;
    let mut text = String::new();
    let limit = u64::try_from(limit_bytes).ok()? + 1;
    file.take(limit).read_to_string(&mut text).ok()?;
    (text.len() <= limit_bytes).then_some(text)
}
