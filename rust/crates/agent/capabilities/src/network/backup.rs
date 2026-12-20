//! Netplan configuration backup and restore, ported from Go's
//! `internal/agentcore/sysconfig/network_netplan_backup.go`.

use std::fs::{self, File, FileTimes, OpenOptions};
use std::io;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};

use labtether_agent_config::gopath;
use labtether_agent_core::fsutil::create_temp_dir;

pub(crate) const NETPLAN_CONFIG_DIR: &str = "/etc/netplan";

/// Snapshots `/etc/netplan` into a unique temp directory under `std::env::temp_dir()`.
pub(crate) fn backup_netplan_config() -> Result<String, String> {
    backup_netplan_dir(Path::new(NETPLAN_CONFIG_DIR), &std::env::temp_dir())
}

/// Restores a snapshot previously created by [`backup_netplan_config`] back to
/// `/etc/netplan`. Rejects any path outside `std::env::temp_dir()`.
pub(crate) fn restore_netplan_config(backup_ref: &str) -> Result<(), String> {
    let target = Path::new(NETPLAN_CONFIG_DIR);
    if gopath::clean(NETPLAN_CONFIG_DIR) != "/etc/netplan" {
        return Err("unsafe netplan target path".to_owned());
    }
    restore_netplan_dir(backup_ref, &std::env::temp_dir(), target)
}

pub(crate) fn backup_netplan_dir(config_dir: &Path, temp_root: &Path) -> Result<String, String> {
    let meta = fs::metadata(config_dir).map_err(|e| e.to_string())?;
    if !meta.is_dir() {
        return Err(format!("{} is not a directory", config_dir.display()));
    }
    let root = create_temp_dir(temp_root, "labtether-network-").map_err(|e| e.to_string())?;
    let dst = root.join("etc").join("netplan");
    if let Err(err) = copy_dir(config_dir, &dst) {
        let _ = fs::remove_dir_all(&root);
        return Err(err);
    }
    Ok(root.to_string_lossy().into_owned())
}

pub(crate) fn restore_netplan_dir(
    backup_ref: &str,
    temp_root: &Path,
    target_dir: &Path,
) -> Result<(), String> {
    let trimmed = backup_ref.trim();
    let clean_ref = gopath::clean(trimmed);
    let clean_tmp = gopath::clean(&temp_root.to_string_lossy());
    let prefix = format!("{}/", clean_tmp.trim_end_matches('/'));
    if !gopath::is_abs(&clean_ref) || !clean_ref.starts_with(&prefix) {
        return Err(format!(
            "backup reference {backup_ref:?} is outside the temp directory"
        ));
    }

    let source = PathBuf::from(&clean_ref).join("etc").join("netplan");
    let meta = fs::metadata(&source).map_err(|e| e.to_string())?;
    if !meta.is_dir() {
        return Err(format!("{} is not a directory", source.display()));
    }

    if let Err(err) = fs::remove_dir_all(target_dir)
        && err.kind() != io::ErrorKind::NotFound
    {
        return Err(err.to_string());
    }
    copy_dir(&source, target_dir)
}

pub(crate) fn copy_dir(src: &Path, dst: &Path) -> Result<(), String> {
    let src_meta = fs::symlink_metadata(src).map_err(|e| e.to_string())?;
    if !src_meta.is_dir() {
        return Err(format!("{} is not a directory", src.display()));
    }
    let mode = src_meta.permissions().mode() & 0o777;
    fs::DirBuilder::new()
        .recursive(true)
        .mode(mode)
        .create(dst)
        .map_err(|e| e.to_string())?;
    fs::set_permissions(dst, fs::Permissions::from_mode(mode)).map_err(|e| e.to_string())?;

    for entry in fs::read_dir(src).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let src_path = entry.path();
        let dst_path = dst.join(entry.file_name());
        let meta = fs::symlink_metadata(&src_path).map_err(|e| e.to_string())?;
        let ft = meta.file_type();
        if ft.is_dir() {
            copy_dir(&src_path, &dst_path)?;
        } else if ft.is_symlink() {
            let target = fs::read_link(&src_path).map_err(|e| e.to_string())?;
            symlink(&target, &dst_path).map_err(|e| e.to_string())?;
        } else if ft.is_file() {
            copy_file(&src_path, &dst_path, &meta)?;
        } else {
            return Err(format!(
                "unsupported netplan entry {}: non-regular file",
                src_path.display()
            ));
        }
    }
    Ok(())
}

fn copy_file(src: &Path, dst: &Path, meta: &fs::Metadata) -> Result<(), String> {
    let mode = meta.permissions().mode() & 0o777;
    let mut input = File::open(src).map_err(|e| e.to_string())?;
    let mut output = OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .mode(mode)
        .open(dst)
        .map_err(|e| e.to_string())?;
    io::copy(&mut input, &mut output).map_err(|e| e.to_string())?;
    output
        .set_permissions(fs::Permissions::from_mode(mode))
        .map_err(|e| e.to_string())?;
    if let Ok(mtime) = meta.modified() {
        let times = FileTimes::new().set_accessed(mtime).set_modified(mtime);
        let _ = output.set_times(times);
    }
    Ok(())
}
