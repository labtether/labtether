//! Atomic `authorized_keys` rewriting, `hub-ssh-key.json` record persistence,
//! and bounded host public key reading (`/etc/ssh/ssh_host_*_key.pub`),
//! ported from Go's `authorized_keys_file*.go`, `ssh_key_record.go`, and
//! `ssh_host_keys.go`.

use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::os::unix::fs::{MetadataExt, PermissionsExt, fchown};
use std::path::{Path, PathBuf};

use labtether_agent_core::fsutil::{self, PRIVATE, create_temp_file};
use serde::{Deserialize, Serialize};

use super::parse::{marshal_authorized_key, parse_authorized_key, validate_authorized_key};

pub(crate) const HUB_SSH_KEY_RECORD_NAME: &str = "hub-ssh-key.json";
const MAX_RECORD_BYTES: usize = 16 * 1024;
pub(crate) const MAX_SSH_HOST_KEYS: usize = 8;
const MAX_HOST_KEY_FILE_BYTES: usize = 16 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct HubSshKeyRecord {
    pub authorized_keys_path: String,
    pub key_line: String,
}

/// Replaces `authorized_keys` through a temp file beside the target and
/// rename, preserving mode, owner/group (for `sshd` `StrictModes`), and any
/// symlink at `path` (updating its resolved target).
pub(crate) fn write_authorized_keys(path: &Path, content: &[u8]) -> Result<(), String> {
    let target = authorized_keys_target(path)?;
    let original = match fs::metadata(&target) {
        Ok(meta) => {
            if !meta.is_file() {
                return Err(format!(
                    "refusing to replace non-regular authorized_keys {}",
                    target.display()
                ));
            }
            Some(meta)
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => None,
        Err(err) => return Err(format!("failed to inspect authorized_keys: {err}")),
    };
    let mode = original
        .as_ref()
        .map_or(0o600, |meta| meta.permissions().mode() & 0o777);
    let dir = target
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));

    let (tmp_path, mut tmp) = create_temp_file(dir, ".authorized_keys.labtether-tmp-", mode)
        .map_err(|e| format!("failed to create authorized_keys temp file: {e}"))?;

    let result = (|| -> Result<(), String> {
        tmp.set_permissions(fs::Permissions::from_mode(mode))
            .map_err(|e| format!("failed to set authorized_keys mode: {e}"))?;
        if let Some(orig) = original.as_ref() {
            keep_owner(orig, &tmp)
                .map_err(|e| format!("failed to keep authorized_keys owner and access: {e}"))?;
        }
        tmp.write_all(content)
            .map_err(|e| format!("failed to write authorized_keys: {e}"))?;
        tmp.sync_all()
            .map_err(|e| format!("failed to flush authorized_keys: {e}"))?;
        drop(tmp);
        fs::rename(&tmp_path, &target)
            .map_err(|e| format!("failed to replace authorized_keys: {e}"))?;
        Ok(())
    })();

    if result.is_err() {
        let _ = fs::remove_file(&tmp_path);
        return result;
    }
    if let Ok(handle) = File::open(dir) {
        let _ = handle.sync_all();
    }
    Ok(())
}

fn keep_owner(original: &fs::Metadata, tmp: &File) -> io::Result<()> {
    let current = tmp.metadata()?;
    if current.uid() == original.uid() && current.gid() == original.gid() {
        return Ok(());
    }
    fchown(tmp, Some(original.uid()), Some(original.gid()))
}

fn authorized_keys_target(path: &Path) -> Result<PathBuf, String> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => fs::canonicalize(path)
            .map_err(|e| format!("failed to resolve authorized_keys link: {e}")),
        _ => Ok(path.to_path_buf()),
    }
}

pub(crate) fn save_record(path: &Path, record: &HubSshKeyRecord) -> Result<(), String> {
    let raw = serde_json::to_vec(record).map_err(|e| e.to_string())?;
    fsutil::write_atomic(path, &raw, PRIVATE).map_err(|e| e.to_string())
}

/// Reads and validates a `hub-ssh-key.json` record: bounded regular non-symlink
/// file, valid key line, absolute path naming `authorized_keys` or
/// `administrators_authorized_keys`.
pub(crate) fn load_record(path: &Path) -> Option<HubSshKeyRecord> {
    let raw = read_bounded_regular_file(path, MAX_RECORD_BYTES).ok()?;
    let record: HubSshKeyRecord = serde_json::from_slice(&raw).ok()?;
    let validated = validate_authorized_key(&record.key_line).ok()?;
    if validated != record.key_line {
        return None;
    }
    let target = Path::new(&record.authorized_keys_path);
    let base = target.file_name()?.to_str()?.to_ascii_lowercase();
    if !target.is_absolute()
        || (base != "authorized_keys" && base != "administrators_authorized_keys")
    {
        return None;
    }
    Some(record)
}

/// Reads up to `max_bytes` from a regular non-symlink file.
pub(crate) fn read_bounded_regular_file(path: &Path, max_bytes: usize) -> io::Result<Vec<u8>> {
    let meta = fs::symlink_metadata(path)?;
    if !meta.file_type().is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "not a regular file",
        ));
    }
    let file = File::open(path)?;
    let mut buf = Vec::new();
    file.take((max_bytes + 1) as u64).read_to_end(&mut buf)?;
    if buf.len() > max_bytes {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "file exceeds size limit",
        ));
    }
    Ok(buf)
}

/// Go's `readSSHHostKeys`: reads regular (non-symlink) `ssh_host_*_key.pub`
/// files from `dir` in sorted order, strips comments, deduplicates, and caps
/// at 8 host keys.
pub(crate) fn read_ssh_host_keys(dir: &Path) -> Vec<String> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut paths: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|name| name.starts_with("ssh_host_") && name.ends_with("_key.pub"))
        })
        .collect();
    paths.sort();

    let mut keys = Vec::new();
    let mut seen = HashSet::new();
    for path in paths {
        let Ok(data) = read_bounded_regular_file(&path, MAX_HOST_KEY_FILE_BYTES) else {
            continue;
        };
        let text = String::from_utf8_lossy(&data);
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let Ok(parsed) = parse_authorized_key(line) else {
                continue;
            };
            let encoded = marshal_authorized_key(&parsed);
            if seen.insert(encoded.clone()) {
                keys.push(encoded);
                if keys.len() == MAX_SSH_HOST_KEYS {
                    return keys;
                }
            }
        }
    }
    keys
}
