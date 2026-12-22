//! File steps that survive a power loss: written and flushed first, then put in place at once.

use std::fs::{self, File, OpenOptions};
use std::io::{self, ErrorKind, Read, Write};
use std::path::Path;

use data_encoding::HEXLOWER;
use sha2::{Digest, Sha256};

pub fn sha256_of(path: &Path) -> io::Result<String> {
    let mut file = File::open(path)?;
    let mut hash = Sha256::new();
    let mut buffer = vec![0; 64 * 1024];
    loop {
        match file.read(&mut buffer)? {
            0 => return Ok(HEXLOWER.encode(&hash.finalize())),
            read => hash.update(&buffer[..read]),
        }
    }
}

/// A new file that only this account can read, write and run. A file of that name is replaced.
pub fn create_private(path: &Path) -> io::Result<File> {
    remove(path)?;
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o700);
    options.open(path)
}

/// Renames `from` over `to`, and makes sure the rename itself is on the disk.
pub fn put_in_place(from: &Path, to: &Path) -> io::Result<()> {
    fs::rename(from, to)?;
    flush_folder(to)
}

/// Writes a small file in one step.
pub fn write_whole(path: &Path, part: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut file = create_private(part)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);
    put_in_place(part, path)
}

/// Copies a program and flushes the copy. The copy keeps the original's permissions.
pub fn copy_program(from: &Path, to: &Path) -> io::Result<()> {
    remove(to)?;
    fs::copy(from, to)?;
    // Windows flushes only files that are open for writing.
    OpenOptions::new().append(true).open(to)?.sync_all()
}

#[cfg(unix)]
pub fn flush_folder(file: &Path) -> io::Result<()> {
    match file.parent() {
        Some(folder) => File::open(folder)?.sync_all(),
        None => Ok(()),
    }
}

/// Windows writes a rename to its journal, and a folder cannot be flushed there.
#[cfg(not(unix))]
pub fn flush_folder(_file: &Path) -> io::Result<()> {
    Ok(())
}

pub fn remove(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(err) if err.kind() != ErrorKind::NotFound => Err(err),
        _ => Ok(()),
    }
}

/// The free space that programs without special rights may use, when the system says it.
#[cfg(unix)]
pub fn free_bytes(folder: &Path) -> Option<u64> {
    let info = rustix::fs::statvfs(folder).ok()?;
    Some(info.f_bavail.saturating_mul(info.f_frsize))
}

#[cfg(not(unix))]
pub fn free_bytes(_folder: &Path) -> Option<u64> {
    None
}

/// What went wrong with a file, for a person.
pub fn explain(err: &io::Error, path: &Path) -> String {
    let folder = path.parent().unwrap_or(path).display();
    match err.kind() {
        ErrorKind::StorageFull => format!("There is no free space left in {folder}."),
        ErrorKind::PermissionDenied => format!("The agent may not write in {folder}."),
        ErrorKind::ReadOnlyFilesystem => format!("{folder} is read-only."),
        _ => format!("{}: {err}", path.display()),
    }
}
