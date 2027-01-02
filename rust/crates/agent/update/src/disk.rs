//! File steps that survive a power loss: written and flushed first, then put in place at once.

use std::fs::{self, File, OpenOptions};
use std::io::{self, ErrorKind, Read, Write};
use std::path::{Path, PathBuf};

use data_encoding::HEXLOWER;
use sha2::{Digest, Sha256};

/// Every change on the disk passes here first. A test lets the power fail at any of them.
#[cfg(not(test))]
fn step() -> io::Result<()> {
    Ok(())
}

#[cfg(test)]
pub mod power;
#[cfg(test)]
use power::step;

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
    step()?;
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o700);
    options.open(path)
}

/// Renames `from` over `to`, and makes sure the rename itself is on the disk.
pub fn put_in_place(from: &Path, to: &Path) -> io::Result<()> {
    step()?;
    fs::rename(from, to)?;
    flush_folder(to)
}

/// Puts the program `from` in the place of `program`, which may still run. Windows then does not
/// let anybody replace the file, but it can move to `folder`.
pub fn swap_program(from: &Path, program: &Path, folder: &Path) -> io::Result<()> {
    match put_in_place(from, program) {
        Err(_) if cfg!(windows) => {}
        done => return done,
    }
    let aside = free_name(folder)?;
    step()?;
    fs::rename(program, &aside)?;
    // After a power loss here there is no program, and the guard puts the earlier one back.
    step()?;
    fs::rename(from, program).inspect_err(|_| {
        let _ = fs::rename(&aside, program);
    })
}

/// Moved here by [`swap_program`].
const ASIDE: &str = "aside-";
const MAX_ASIDE: usize = 16;

fn free_name(folder: &Path) -> io::Result<PathBuf> {
    (0..MAX_ASIDE)
        .map(|number| folder.join(format!("{ASIDE}{number}.exe")))
        .find(|path| remove(path).is_ok())
        .ok_or_else(|| io::Error::other("earlier agents are still running"))
}

/// Removes the programs that were moved aside. One that still runs stays until the next time.
pub fn remove_aside(folder: &Path) {
    let files = fs::read_dir(folder).into_iter().flatten().flatten();
    for file in files.filter(|file| file.file_name().to_string_lossy().starts_with(ASIDE)) {
        let _ = fs::remove_file(file.path());
    }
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
    step()?;
    fs::copy(from, to)?;
    // Windows flushes only files that are open for writing.
    OpenOptions::new().append(true).open(to)?.sync_all()
}

/// Another name for the same file. It needs no space.
pub fn link_program(from: &Path, to: &Path) -> io::Result<()> {
    remove(to)?;
    step()?;
    fs::hard_link(from, to)
}

#[cfg(unix)]
pub fn flush_folder(file: &Path) -> io::Result<()> {
    match file.parent() {
        Some(folder) => flush(folder),
        None => Ok(()),
    }
}

#[cfg(unix)]
pub fn flush(folder: &Path) -> io::Result<()> {
    File::open(folder)?.sync_all()
}

/// Windows writes a rename to its journal, and a folder cannot be flushed there.
#[cfg(not(unix))]
pub fn flush_folder(_file: &Path) -> io::Result<()> {
    Ok(())
}

#[cfg(not(unix))]
pub fn flush(_folder: &Path) -> io::Result<()> {
    Ok(())
}

pub fn remove(path: &Path) -> io::Result<()> {
    if fs::symlink_metadata(path).is_ok() {
        step()?;
    }
    match fs::remove_file(path) {
        Err(err) if err.kind() != ErrorKind::NotFound => Err(err),
        _ => Ok(()),
    }
}

/// Also removes a folder, with everything in it.
pub fn remove_all(path: &Path) -> io::Result<()> {
    if !fs::symlink_metadata(path).is_ok_and(|about| about.is_dir()) {
        return remove(path);
    }
    step()?;
    fs::remove_dir_all(path)
}

/// A new folder that everybody can open. A missing folder above it is not made.
pub fn make_folder(path: &Path) -> io::Result<()> {
    step()?;
    fs::create_dir(path)?;
    #[cfg(unix)]
    set_mode(&File::open(path)?, 0o755)?;
    Ok(())
}

#[cfg(unix)]
pub fn set_mode(file: &File, mode: u32) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    file.set_permissions(fs::Permissions::from_mode(mode))
}

/// The rights come from the folder above there.
#[cfg(not(unix))]
pub fn set_mode(_file: &File, _mode: u32) -> io::Result<()> {
    Ok(())
}

/// Lets two folders change places. Each of the two names always leads to a whole one.
#[cfg(unix)]
pub fn exchange(one: &Path, other: &Path) -> io::Result<()> {
    use rustix::fs::{CWD, RenameFlags, renameat_with};
    step()?;
    renameat_with(CWD, one, CWD, other, RenameFlags::EXCHANGE)?;
    flush_folder(one)?;
    flush_folder(other)
}

#[cfg(not(unix))]
pub fn exchange(_one: &Path, _other: &Path) -> io::Result<()> {
    Err(ErrorKind::Unsupported.into())
}

/// Whether a rename can move something from one to the other.
#[cfg(unix)]
pub fn is_one_disk(one: &Path, other: &Path) -> io::Result<bool> {
    use std::os::unix::fs::MetadataExt;
    Ok(fs::metadata(one)?.dev() == fs::metadata(other)?.dev())
}

#[cfg(not(unix))]
pub fn is_one_disk(_one: &Path, _other: &Path) -> io::Result<bool> {
    Ok(true)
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

#[cfg(all(test, windows))]
mod tests {
    use std::process::{Command, Stdio};

    use super::*;

    /// Risk: the helper for Remote View runs in the session of a person, so Windows refuses to
    /// swap in the new agent, or the earlier program stays on the disk for ever.
    #[test]
    fn a_program_that_still_runs_makes_room() {
        let folder = std::env::temp_dir().join(format!("lt-swap-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        let (program, new) = (folder.join("agent.exe"), folder.join("new.exe"));
        fs::copy(r"C:\Windows\System32\ping.exe", &program).unwrap();
        fs::write(&new, b"new").unwrap();
        #[allow(clippy::disallowed_methods)]
        let mut helper = Command::new(&program)
            .args(["-n", "60", "127.0.0.1"])
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let aside = || fs::read_dir(&folder).unwrap().count() - 1;

        assert!(fs::rename(&new, &program).is_err(), "Windows lets it now");
        swap_program(&new, &program, &folder).unwrap();
        assert_eq!(fs::read(&program).unwrap(), b"new");
        remove_aside(&folder);
        assert_eq!(aside(), 1, "it still runs");
        helper.kill().unwrap();
        helper.wait().unwrap();
        remove_aside(&folder);
        assert_eq!(aside(), 0);
        fs::remove_dir_all(&folder).unwrap();
    }
}
