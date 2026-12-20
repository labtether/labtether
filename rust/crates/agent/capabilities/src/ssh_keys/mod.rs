//! Hub SSH key management: `ssh_key.install` and `ssh_key.remove`, ported
//! from Go's `internal/agentcore/ssh_key_handler.go`, `ssh_key_record.go`,
//! `ssh_key_target_unix.go`, `authorized_keys_file*.go`, and `ssh_host_keys.go`.
//!
//! Serializes all `authorized_keys` rewrites with a mutex, validates every
//! OpenSSH public key line, writes atomically preserving permissions/owner/
//! symlinks, records newly added keys in `hub-ssh-key.json` beside the agent
//! token, and returns regular `ssh_host_*_key.pub` host keys from `/etc/ssh`.
//! Advertised as `cap_ssh_keys=manage` on Linux.

mod files;
mod parse;
#[cfg(test)]
mod tests;

use std::fs;
use std::io;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use labtether_agent_config::Settings;
use labtether_agent_core::Features;
use labtether_agent_platform::process::current_user_account;
use labtether_protocol::{
    MSG_SSH_KEY_INSTALL, MSG_SSH_KEY_INSTALLED, MSG_SSH_KEY_REMOVE, MSG_SSH_KEY_REMOVED, Message,
    SSHKeyInstallData, SSHKeyInstalledData, SSHKeyRemoveData,
};

use files::{
    HUB_SSH_KEY_RECORD_NAME, HubSshKeyRecord, load_record, read_ssh_host_keys, save_record,
    write_authorized_keys,
};
#[cfg(test)]
use parse::is_hub_ssh_key_line;
use parse::validate_authorized_key;

const LINUX_HOST_KEY_DIR: &str = "/etc/ssh";

#[derive(Debug, Clone)]
pub(crate) struct SshKeyTarget {
    pub path: PathBuf,
    pub ssh_user: String,
    pub home_dir: String,
}

pub(crate) struct SshKeyStore {
    mu: Mutex<()>,
    hostname: String,
    record_path: Option<PathBuf>,
    host_key_dir: PathBuf,
    target_resolver: Box<dyn Fn() -> Result<SshKeyTarget, String> + Send + Sync>,
}

impl SshKeyStore {
    pub(crate) fn new(settings: &Settings) -> Self {
        let record_path = record_path_for(&settings.token_file);
        Self {
            mu: Mutex::new(()),
            hostname: settings.hostname.clone(),
            record_path,
            host_key_dir: PathBuf::from(LINUX_HOST_KEY_DIR),
            target_resolver: Box::new(resolve_linux_target),
        }
    }

    #[cfg(test)]
    pub(crate) fn for_test(
        hostname: &str,
        record_path: Option<PathBuf>,
        host_key_dir: PathBuf,
        target: SshKeyTarget,
    ) -> Self {
        Self {
            mu: Mutex::new(()),
            hostname: hostname.to_owned(),
            record_path,
            host_key_dir,
            target_resolver: Box::new(move || Ok(target.clone())),
        }
    }

    pub(crate) fn handle_install(&self, message: &Message) -> Option<Message> {
        let req: SSHKeyInstallData = match message.decode() {
            Ok(req) => req,
            Err(err) => {
                log::warn!("ssh-key: invalid install request: {err}");
                return None;
            }
        };
        let pub_key = match validate_authorized_key(&req.public_key) {
            Ok(key) => key,
            Err(err) => {
                log::warn!("ssh-key: rejecting install request: {err}");
                return None;
            }
        };
        let target = match (self.target_resolver)() {
            Ok(target) => target,
            Err(err) => {
                log::warn!("ssh-key: hub public key not installed: {err}");
                return None;
            }
        };
        if let Err(err) = self.install_key(&target.path, &pub_key) {
            log::warn!("ssh-key: failed to install public key: {err}");
            return None;
        }
        let resp = SSHKeyInstalledData {
            username: target.ssh_user,
            hostname: self.hostname.clone(),
            home_dir: target.home_dir,
            host_keys: read_ssh_host_keys(&self.host_key_dir),
        };
        Message::with_data(MSG_SSH_KEY_INSTALLED, "", &resp).ok()
    }

    pub(crate) fn handle_remove(&self, message: &Message) -> Option<Message> {
        let req: SSHKeyRemoveData = match message.decode() {
            Ok(req) => req,
            Err(err) => {
                log::warn!("ssh-key: invalid remove request: {err}");
                return None;
            }
        };
        let pub_key = match validate_authorized_key(&req.public_key) {
            Ok(key) => key,
            Err(err) => {
                log::warn!("ssh-key: rejecting remove request: {err}");
                return None;
            }
        };
        let target = match (self.target_resolver)() {
            Ok(target) => target,
            Err(err) => {
                log::warn!("ssh-key: hub public key not removed: {err}");
                return None;
            }
        };
        if let Err(err) = self.remove_key(&target.path, &pub_key) {
            log::warn!("ssh-key: failed to remove public key: {err}");
            return None;
        }
        let resp = SSHKeyInstalledData {
            username: target.ssh_user,
            hostname: self.hostname.clone(),
            home_dir: target.home_dir,
            host_keys: Vec::new(),
        };
        Message::with_data(MSG_SSH_KEY_REMOVED, "", &resp).ok()
    }

    pub(crate) fn install_key(&self, auth_keys_path: &Path, pub_key: &str) -> Result<(), String> {
        let _guard = self.mu.lock().unwrap_or_else(|e| e.into_inner());
        let added = install_public_key_locked(auth_keys_path, pub_key)?;
        if added && let Some(record_path) = self.record_path.as_deref() {
            let record = HubSshKeyRecord {
                authorized_keys_path: auth_keys_path.to_string_lossy().into_owned(),
                key_line: pub_key.to_owned(),
            };
            if let Err(err) = save_record(record_path, &record) {
                log::warn!("ssh-key: warning: uninstall will not find the added key line: {err}");
            }
        }
        Ok(())
    }

    pub(crate) fn remove_key(&self, auth_keys_path: &Path, pub_key: &str) -> Result<(), String> {
        let _guard = self.mu.lock().unwrap_or_else(|e| e.into_inner());
        let target_line = pub_key.trim();
        let _ = remove_lines_locked(auth_keys_path, |line| line == target_line)?;
        if let Some(record_path) = self.record_path.as_deref()
            && let Some(record) = load_record(record_path)
            && record.key_line == pub_key
            && Path::new(&record.authorized_keys_path) == auth_keys_path
        {
            let _ = fs::remove_file(record_path);
        }
        Ok(())
    }

    /// Go's `RemoveRecordedHubSSHKey`: removes the recorded line and any
    /// option-less `labtether-hub` key line, then removes the record file.
    #[cfg(test)]
    pub(crate) fn remove_recorded_keys(&self) -> Result<Vec<PathBuf>, String> {
        let _guard = self.mu.lock().unwrap_or_else(|e| e.into_inner());
        let mut recorded_line = String::new();
        let mut paths: Vec<PathBuf> = Vec::new();
        if let Some(record_path) = self.record_path.as_deref()
            && fs::symlink_metadata(record_path).is_ok()
        {
            let Some(record) = load_record(record_path) else {
                return Err(format!(
                    "the Hub SSH key record at {} is not valid; check the authorized_keys files by hand",
                    record_path.display()
                ));
            };
            recorded_line = record.key_line;
            paths.push(PathBuf::from(record.authorized_keys_path));
        }
        if paths.is_empty()
            && let Ok(target) = (self.target_resolver)()
        {
            paths.push(target.path);
        }

        let mut changed = Vec::new();
        for path in paths {
            let removed = remove_lines_locked(&path, |line| {
                (!recorded_line.is_empty() && line == recorded_line) || is_hub_ssh_key_line(line)
            })?;
            if removed {
                changed.push(path);
            }
        }
        if let Some(record_path) = self.record_path.as_deref()
            && let Err(err) = fs::remove_file(record_path)
            && err.kind() != io::ErrorKind::NotFound
        {
            return Err(err.to_string());
        }
        Ok(changed)
    }
}

fn record_path_for(token_file: &Path) -> Option<PathBuf> {
    if token_file.as_os_str().is_empty() {
        return None;
    }
    let dir = token_file.parent()?;
    Some(dir.join(HUB_SSH_KEY_RECORD_NAME))
}

fn resolve_linux_target() -> Result<SshKeyTarget, String> {
    let (username, home) = current_user_account();
    let home = home.ok_or_else(|| "cannot determine home directory".to_owned())?;
    let home_dir = home.to_string_lossy().into_owned();
    Ok(SshKeyTarget {
        path: home.join(".ssh").join("authorized_keys"),
        ssh_user: username,
        home_dir,
    })
}

fn install_public_key_locked(auth_keys_path: &Path, pub_key: &str) -> Result<bool, String> {
    if let Some(ssh_dir) = auth_keys_path.parent() {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(ssh_dir)
            .map_err(|e| format!("failed to create .ssh directory: {e}"))?;
    }
    let existing = match fs::read(auth_keys_path) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == io::ErrorKind::NotFound => Vec::new(),
        Err(err) => return Err(format!("failed to read authorized_keys: {err}")),
    };
    let key_line = pub_key.trim();
    let existing_text = String::from_utf8_lossy(&existing);
    if existing_text
        .split('\n')
        .any(|line| line.trim() == key_line)
    {
        return Ok(false);
    }
    let mut content = existing_text.into_owned();
    if !content.is_empty() && !content.ends_with('\n') {
        content.push('\n');
    }
    content.push_str(key_line);
    content.push('\n');
    write_authorized_keys(auth_keys_path, content.as_bytes())?;
    Ok(true)
}

fn remove_lines_locked<F>(auth_keys_path: &Path, matches: F) -> Result<bool, String>
where
    F: Fn(&str) -> bool,
{
    let existing = match fs::read(auth_keys_path) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(err) => return Err(format!("failed to read authorized_keys: {err}")),
    };
    let text = String::from_utf8_lossy(&existing);
    let mut filtered = Vec::new();
    let mut removed = false;
    for line in text.split('\n') {
        let trimmed = line.trim();
        if !trimmed.is_empty() && matches(trimmed) {
            removed = true;
            continue;
        }
        filtered.push(line);
    }
    if !removed {
        return Ok(false);
    }
    let content = filtered.join("\n");
    write_authorized_keys(auth_keys_path, content.as_bytes())?;
    Ok(true)
}

pub fn register(features: &mut Features, settings: &Settings) {
    let store = Arc::new(SshKeyStore::new(settings));
    let install_store = Arc::clone(&store);
    features.on_message(MSG_SSH_KEY_INSTALL, move |msg| {
        install_store.handle_install(msg)
    });
    features.on_message(MSG_SSH_KEY_REMOVE, move |msg| store.handle_remove(msg));
}
