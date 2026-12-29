//! Private managed directory setup and root-scoped YAML writing for Docker
//! Compose `deploy` actions on Linux.
//! Ported from Go's `internal/agentcore/docker/{compose_deploy.go,compose_deploy_unix.go}`.

use std::fs;
use std::io::{ErrorKind, Write};
#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::{Path, PathBuf};

#[cfg(unix)]
use labtether_agent_platform::process::{current_euid, current_user_account};
use labtether_agent_platform::scoped_fs::ScopedRoot;
use labtether_protocol::DockerComposeActionData;

use super::compose::{self, Selection, valid_project_name};
use super::engine::block_on_once;
use super::transport::EngineEndpoint;

pub(crate) const COMPOSE_DEPLOY_FILE_NAME: &str = "docker-compose.yml";
pub(crate) const COMPOSE_ENV_FILE_NAME: &str = ".env";
const ERR_COMPOSE_DEPLOY_DIR: &str = "config_dir must be the stack's managed directory or the working directory of its existing Compose project";

/// Returns the persistent managed stacks root directory.
pub(crate) fn default_compose_stacks_root() -> PathBuf {
    #[cfg(unix)]
    {
        if current_euid() == 0 {
            return PathBuf::from("/var/lib/labtether/stacks");
        }
        if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
            return PathBuf::from(xdg).join("labtether").join("stacks");
        }
        if let (_, Some(home)) = current_user_account() {
            return home.join(".config").join("labtether").join("stacks");
        }
        std::env::temp_dir().join("labtether-stacks")
    }
    #[cfg(windows)]
    {
        let program_data = std::env::var("ProgramData").ok();
        let base =
            labtether_agent_platform::windows::windows_default_config_dir(program_data.as_deref());
        base.join("stacks")
    }
}

/// Prepares the target directory and writes `docker-compose.yml` for a
/// Compose `deploy` action.
pub(crate) fn prepare_compose_deploy(
    endpoint: &EngineEndpoint,
    stacks_root: &Path,
    req: &DockerComposeActionData,
) -> Result<Selection, String> {
    let name = &req.stack_name;
    if !valid_project_name(name) {
        return Err("invalid native Compose project name".to_owned());
    }
    if req.compose_yaml.trim().is_empty() {
        return Err("compose_yaml is required".to_owned());
    }

    let managed_dir = stacks_root.join(name);
    let (dir, managed) =
        if !req.config_dir.is_empty() && !same_compose_dir(&req.config_dir, &managed_dir) {
            let existing = existing_compose_project_dir(endpoint, name)?;
            if !same_compose_dir(&req.config_dir, Path::new(&existing)) {
                return Err(ERR_COMPOSE_DEPLOY_DIR.to_owned());
            }
            (PathBuf::from(existing), false)
        } else {
            (managed_dir, true)
        };

    let dir_str = dir.to_string_lossy().into_owned();
    let file_str = dir
        .join(COMPOSE_DEPLOY_FILE_NAME)
        .to_string_lossy()
        .into_owned();
    let selected = Selection {
        name: name.clone(),
        dir: dir_str,
        files: vec![file_str],
    };
    if !req.config_files.is_empty() && selected.files != req.config_files {
        return Err("deploy must select only its written Compose file".to_owned());
    }

    if managed {
        if let Some(parent) = stacks_root.parent() {
            let mut builder = fs::DirBuilder::new();
            builder.recursive(true);
            #[cfg(unix)]
            builder.mode(0o700);
            builder.create(parent).map_err(|e| e.to_string())?;
            ensure_private_compose_dir(parent)?;
        }
        ensure_private_compose_dir(stacks_root)?;
        ensure_private_compose_dir(&dir)?;
    }

    write_compose_deploy_file(&dir, req.compose_yaml.as_bytes())?;
    Ok(selected)
}

fn existing_compose_project_dir(endpoint: &EngineEndpoint, name: &str) -> Result<String, String> {
    let rows =
        block_on_once(endpoint.compose_project_containers(name))?.map_err(|e| e.to_string())?;
    let stacks = compose::infer(&rows, false);
    if stacks.len() != 1 || !stacks[0].selection_error.is_empty() {
        return Err("Compose project labels are missing or inconsistent".to_owned());
    }
    Ok(stacks[0].config_dir.clone())
}

pub(crate) fn same_compose_dir(named: &str, dir: &Path) -> bool {
    if Path::new(named) == dir {
        return true;
    }
    #[cfg(unix)]
    {
        if !named.starts_with('/') {
            return false;
        }
        let clean_named = crate::files::clean_path_for_docker(named);
        if clean_named != named {
            return false;
        }
    }
    #[cfg(windows)]
    {
        if !Path::new(named).is_absolute() {
            return false;
        }
    }
    let Ok(named_real) = fs::canonicalize(named) else {
        return false;
    };
    let Ok(dir_real) = fs::canonicalize(dir) else {
        return false;
    };
    named_real == dir_real
}

/// Creates or verifies a private agent-owned directory (`uid == euid` and
/// `mode & 0o022 == 0` on Unix).
pub(crate) fn ensure_private_compose_dir(path: &Path) -> Result<(), String> {
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    builder.mode(0o700);
    match builder.create(path) {
        Ok(()) => {}
        Err(err) if err.kind() == ErrorKind::AlreadyExists => {}
        Err(err) => return Err(err.to_string()),
    }
    let meta = fs::symlink_metadata(path).map_err(|e| e.to_string())?;
    if !meta.file_type().is_dir() || !compose_dir_is_private(&meta) {
        return Err(format!(
            "Compose stack directory {:?} is not a private agent-owned directory",
            path.display().to_string()
        ));
    }
    Ok(())
}

fn compose_dir_is_private(meta: &fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        meta.uid() == current_euid() && (meta.mode() & 0o022 == 0)
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
        true
    }
}

/// Writes `docker-compose.yml` inside `dir` through kernel-scoped
/// [`ScopedRoot`], refusing symlinks or non-regular files.
pub(crate) fn write_compose_deploy_file(dir: &Path, data: &[u8]) -> Result<(), String> {
    write_private_stack_file(dir, COMPOSE_DEPLOY_FILE_NAME, data)
}

/// Writes `.env` inside `dir` through [`ScopedRoot`] with `0600` permissions,
/// refusing symlinks or non-regular files.
pub(crate) fn write_compose_env_file(dir: &Path, data: &[u8]) -> Result<(), String> {
    write_private_stack_file(dir, COMPOSE_ENV_FILE_NAME, data)
}

/// Removes `.env` inside `dir` through [`ScopedRoot`] when present.
pub(crate) fn remove_compose_env_file(dir: &Path) -> Result<(), String> {
    let root = ScopedRoot::open(dir)
        .map_err(|err| format!("Compose project directory is unavailable: {err}"))?;
    match root.lstat(COMPOSE_ENV_FILE_NAME) {
        Ok(info) if !info.is_regular() => Err(format!(
            "existing {COMPOSE_ENV_FILE_NAME} is not a regular file"
        )),
        Ok(_) => root
            .remove(COMPOSE_ENV_FILE_NAME)
            .map_err(|e| e.to_string()),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err.to_string()),
    }
}

fn write_private_stack_file(dir: &Path, file_name: &str, data: &[u8]) -> Result<(), String> {
    let root = ScopedRoot::open(dir)
        .map_err(|err| format!("Compose project directory is unavailable: {err}"))?;
    match root.lstat(file_name) {
        Ok(info) if !info.is_regular() => {
            return Err(format!("existing {file_name} is not a regular file"));
        }
        Ok(_) => {}
        Err(err) if err.kind() == ErrorKind::NotFound => {}
        Err(err) => return Err(err.to_string()),
    }
    let mut file = root
        .open_file_write_trunc(file_name, 0o600)
        .map_err(|e| e.to_string())?;
    file.write_all(data).map_err(|e| e.to_string())?;
    file.sync_all().map_err(|e| e.to_string())
}
