//! Atomic writes of the agent's state files, ported from Go's
//! `writeManagedFileAtomic`: a new file is written beside the target with its
//! final mode, synced, then renamed over the target. A symlink planted at the
//! target is replaced, never followed.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

/// Mode for tokens, keys and enrollment state.
pub const PRIVATE: u32 = 0o600;
/// Mode for the public key, fingerprint and saved CA.
pub const PUBLIC: u32 = 0o644;

/// Writes `data` to `path` with `mode`, creating the folder (0700) if needed.
pub fn write_atomic(path: &Path, data: &[u8], mode: u32) -> io::Result<()> {
    let dir = path
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut dir_builder = fs::DirBuilder::new();
    dir_builder.recursive(true);
    #[cfg(unix)]
    dir_builder.mode(0o700);
    dir_builder.create(dir)?;
    let dir_meta = fs::symlink_metadata(dir)?;
    if !dir_meta.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "refusing an unsafe state folder",
        ));
    }
    let (tmp_path, mut file) = create_temp_file(dir, ".labtether-tmp-", mode)?;
    let result = (|| {
        #[cfg(unix)]
        file.set_permissions(fs::Permissions::from_mode(mode))?;
        file.write_all(data)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&tmp_path, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp_path);
    }
    result
}

/// Creates a uniquely named regular file in `dir` with `prefix` and `mode`
/// (`O_CREAT | O_EXCL`, never following symlinks).
pub fn create_temp_file(dir: &Path, prefix: &str, mode: u32) -> io::Result<(PathBuf, fs::File)> {
    for _ in 0..16 {
        let mut suffix = [0u8; 8];
        aws_lc_rs::rand::fill(&mut suffix).map_err(|_| io::Error::other("no system randomness"))?;
        let name = format!("{prefix}{}", data_encoding::HEXLOWER.encode(&suffix));
        let tmp_path = dir.join(name);
        // Windows has no mode: a private file gets an ACL for this account,
        // LocalSystem and Administrators as it is created.
        #[cfg(windows)]
        if mode == PRIVATE {
            match labtether_cli_platform::create_private_file(&tmp_path) {
                Ok(file) => return Ok((tmp_path, file)),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error),
            }
        }
        // create_new is O_CREAT|O_EXCL, which never follows a symlink.
        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        opts.mode(mode);
        #[cfg(not(unix))]
        let _ = mode;
        match opts.open(&tmp_path) {
            Ok(file) => return Ok((tmp_path, file)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "could not create a temporary file",
    ))
}

/// Creates a uniquely named directory (mode 0700) inside `parent` with `prefix`.
pub fn create_temp_dir(parent: &Path, prefix: &str) -> io::Result<PathBuf> {
    for _ in 0..16 {
        let mut suffix = [0u8; 8];
        aws_lc_rs::rand::fill(&mut suffix).map_err(|_| io::Error::other("no system randomness"))?;
        let name = format!("{prefix}{}", data_encoding::HEXLOWER.encode(&suffix));
        let path = parent.join(name);
        #[cfg_attr(not(unix), allow(unused_mut))]
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        builder.mode(0o700);
        match builder.create(&path) {
            Ok(()) => return Ok(path),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "could not create a temporary directory",
    ))
}

/// Generates 16 cryptographically random bytes encoded as 32 lowercase hex digits.
pub fn random_hex_16() -> io::Result<String> {
    let mut bytes = [0u8; 16];
    aws_lc_rs::rand::fill(&mut bytes).map_err(|_| io::Error::other("no system randomness"))?;
    Ok(data_encoding::HEXLOWER.encode(&bytes))
}

/// Removes a file, treating "already gone" as success.
pub fn remove_if_present(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) if is_not_dir(&error) => Ok(()), // ENOTDIR / ERROR_DIRECTORY
        Err(error) => Err(error),
    }
}

fn is_not_dir(error: &io::Error) -> bool {
    #[cfg(unix)]
    {
        error.raw_os_error() == Some(20)
    }
    #[cfg(windows)]
    {
        error.raw_os_error() == Some(267)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = error;
        false
    }
}
