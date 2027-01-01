//! File metadata, directory iteration, and relative path helpers for
//! [`super::scoped_fs::ScopedRoot`] on macOS. Zero `unsafe` code.

use std::ffi::{CStr, CString};
use std::fs::File;
use std::io;

use rustix::fd::{BorrowedFd, OwnedFd};
use rustix::fs::{AtFlags, Dir, FileType, Stat, fstat, statat};
use rustix::io::Errno;

/// Metadata for a file or directory inspected through [`super::scoped_fs::ScopedRoot`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileStat {
    pub size: i64,
    pub raw_mode: u32,
    pub file_type: FileType,
    pub mtime_sec: i64,
    pub uid: u32,
    pub gid: u32,
}

impl FileStat {
    pub(crate) fn from_stat(stat: Stat) -> Self {
        Self {
            size: stat.st_size,
            raw_mode: u32::from(stat.st_mode),
            file_type: FileType::from_raw_mode(stat.st_mode),
            mtime_sec: stat.st_mtime,
            uid: stat.st_uid,
            gid: stat.st_gid,
        }
    }

    /// Reads metadata from an already-opened file descriptor.
    pub fn from_file(file: &File) -> io::Result<Self> {
        fstat(file).map(Self::from_stat).map_err(io::Error::from)
    }

    pub fn is_dir(&self) -> bool {
        self.file_type == FileType::Directory
    }

    pub fn is_regular(&self) -> bool {
        self.file_type == FileType::RegularFile
    }

    pub fn is_symlink(&self) -> bool {
        self.file_type == FileType::Symlink
    }

    /// Permission bits (`0o777`).
    pub fn perm(&self) -> u32 {
        self.raw_mode & 0o777
    }

    /// Formats the mode identically to Go's `io/fs.FileMode.String()`.
    pub fn go_mode_string(&self) -> String {
        let mut out = String::with_capacity(12);
        match self.file_type {
            FileType::Directory => out.push('d'),
            FileType::Symlink => out.push('L'),
            FileType::BlockDevice | FileType::CharacterDevice => out.push('D'),
            FileType::Fifo => out.push('p'),
            FileType::Socket => out.push('S'),
            FileType::RegularFile => {}
            FileType::Unknown => out.push('?'),
        }
        if self.raw_mode & 0o4000 != 0 {
            out.push('u');
        }
        if self.raw_mode & 0o2000 != 0 {
            out.push('g');
        }
        if self.file_type == FileType::CharacterDevice {
            out.push('c');
        }
        if self.raw_mode & 0o1000 != 0 {
            out.push('t');
        }
        if out.is_empty() {
            out.push('-');
        }
        const RWX: &[u8; 9] = b"rwxrwxrwx";
        for (i, &ch) in RWX.iter().enumerate() {
            let bit = 1u32 << (8 - i);
            out.push(if self.raw_mode & bit != 0 {
                char::from(ch)
            } else {
                '-'
            });
        }
        out
    }
}

/// An entry returned by [`ScopedDir::read_batch`].
#[derive(Debug, Clone)]
pub struct ScopedDirEntry {
    pub raw_name: CString,
    pub name: String,
    pub file_type: FileType,
}

/// An open directory handle beneath a [`super::scoped_fs::ScopedRoot`].
pub struct ScopedDir {
    dir: Dir,
    eof: bool,
}

impl ScopedDir {
    pub(crate) fn new(fd: OwnedFd) -> io::Result<Self> {
        Ok(Self {
            dir: Dir::new(fd).map_err(io::Error::from)?,
            eof: false,
        })
    }

    /// Reads up to `max_batch` entries (excluding `.` and `..`). Returns an
    /// empty `Vec` at EOF.
    pub fn read_batch(&mut self, max_batch: usize) -> io::Result<Vec<ScopedDirEntry>> {
        if self.eof {
            return Ok(Vec::new());
        }
        let limit = max_batch.max(1);
        let mut out = Vec::with_capacity(limit.min(256));
        while out.len() < limit {
            match self.dir.read() {
                None => {
                    self.eof = true;
                    break;
                }
                Some(Err(err)) => return Err(io::Error::from(err)),
                Some(Ok(entry)) => {
                    let bytes = entry.file_name().to_bytes();
                    if bytes != b"." && bytes != b".." {
                        out.push(ScopedDirEntry {
                            raw_name: entry.file_name().to_owned(),
                            name: String::from_utf8_lossy(bytes).into_owned(),
                            file_type: entry.file_type(),
                        });
                    }
                }
            }
        }
        Ok(out)
    }

    /// Calls `lstat` on an entry directly inside this open directory.
    pub fn lstat_entry(&self, name: &CStr) -> io::Result<FileStat> {
        let fd = self.dir.fd().map_err(io::Error::from)?;
        statat(fd, name, AtFlags::SYMLINK_NOFOLLOW)
            .map(FileStat::from_stat)
            .map_err(io::Error::from)
    }

    pub(crate) fn fd(&self) -> io::Result<BorrowedFd<'_>> {
        self.dir.fd().map_err(io::Error::from)
    }

    pub(crate) fn rewind(&mut self) {
        self.dir.rewind();
        self.eof = false;
    }
}

pub(crate) fn normalize_rel(rel: &str) -> io::Result<&str> {
    if rel.as_bytes().contains(&0) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "path contains NUL byte",
        ));
    }
    if rel.is_empty() || rel == "." {
        return Ok(".");
    }
    if rel.starts_with('/') {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "path must be relative to root",
        ));
    }
    if rel.split('/').any(|part| part == "..") {
        return Err(io::Error::from(Errno::XDEV));
    }
    Ok(rel)
}

pub(crate) fn split_parent(rel: &str) -> io::Result<(&str, &str)> {
    let rel = normalize_rel(rel)?.trim_end_matches('/');
    if rel.is_empty() || rel == "." {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "cannot operate on root directory itself",
        ));
    }
    match rel.rsplit_once('/') {
        Some((parent, name)) if !name.is_empty() && name != "." && name != ".." => {
            Ok((if parent.is_empty() { "." } else { parent }, name))
        }
        None if rel != "." && rel != ".." => Ok((".", rel)),
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid relative path",
        )),
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::io::{self, Write};
    use std::os::unix::fs::symlink;

    use super::super::scoped_fs::ScopedRoot;

    /// Risk: a symlink pointing outside the allowed root or a `..` segment
    /// escapes `ScopedRoot` on macOS.
    #[test]
    fn macos_scoped_root_blocks_escapes_and_handles_crud() {
        let base = std::env::temp_dir().join(format!("lt-macos-scoped-{}", std::process::id()));
        let outside = std::env::temp_dir().join(format!("lt-macos-out-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let _ = fs::remove_dir_all(&outside);
        fs::create_dir_all(&base).unwrap();
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("secret.txt"), "nope").unwrap();
        symlink(outside.join("secret.txt"), base.join("escape")).unwrap();

        let root = ScopedRoot::open(&base).unwrap();
        root.mkdir_all("nested/dir", 0o750).unwrap();
        {
            let mut f = root
                .open_file_create_excl("nested/dir/a.txt", 0o600)
                .unwrap();
            f.write_all(b"hello").unwrap();
        }
        assert!(root.stat("nested/dir/a.txt").unwrap().is_regular());
        assert_eq!(
            root.open_file_read_nonblock("escape").unwrap_err().kind(),
            io::ErrorKind::CrossesDevices
        );
        assert_eq!(
            root.stat("../secret.txt").unwrap_err().kind(),
            io::ErrorKind::CrossesDevices
        );
        root.rename_new("nested/dir/a.txt", "nested/dir/b.txt")
            .unwrap();
        assert!(root.lstat("nested/dir/b.txt").unwrap().is_regular());
        root.remove_all("nested").unwrap();
        assert!(root.lstat("nested").is_err());

        let _ = fs::remove_dir_all(&base);
        let _ = fs::remove_dir_all(&outside);
    }

    /// Risk: a person cannot correct a capital in the name of a file, or that overwrites another.
    #[test]
    fn a_rename_may_change_only_the_case() {
        let name = format!("lt-rename-case-{}", std::process::id());
        let base = std::env::temp_dir().join(name);
        fs::create_dir_all(&base).unwrap();
        fs::write(base.join("notes.txt"), "notes").unwrap();
        fs::write(base.join("other.txt"), "other").unwrap();
        fs::hard_link(base.join("notes.txt"), base.join("second.txt")).unwrap();

        let root = ScopedRoot::open(&base).unwrap();
        root.rename_new("notes.txt", "Notes.txt").unwrap();
        for taken in ["other.txt", "OTHER.txt", "second.txt"] {
            let error = root.rename_new("Notes.txt", taken).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::AlreadyExists, "{taken}");
        }
        let mut names: Vec<_> = fs::read_dir(&base)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        assert_eq!(names, ["Notes.txt", "other.txt", "second.txt"]);
        assert_eq!(fs::read(base.join("other.txt")).unwrap(), b"other");
        fs::remove_dir_all(&base).unwrap();
    }
}
