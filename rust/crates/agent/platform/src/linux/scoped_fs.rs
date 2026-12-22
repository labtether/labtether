//! Kernel-enforced root-scoped filesystem access for Linux, equivalent to
//! Go's `os.Root`.
//!
//! Every relative path lookup goes through `openat2(2)` with
//! `RESOLVE_BENEATH`, so neither `..` nor any symlink (absolute or relative)
//! can escape the opened root directory descriptor. A root of `/` uses
//! `RESOLVE_IN_ROOT` instead, which follows absolute links. Zero `unsafe` code.

use std::collections::VecDeque;
use std::ffi::{CStr, CString};
use std::fs::File;
use std::io;
use std::path::Path;

use rustix::fd::{AsFd, BorrowedFd, OwnedFd};
use rustix::fs::{
    AtFlags, CWD, FileType, Gid, Mode, OFlags, RawDir, RenameFlags, ResolveFlags, SeekFrom, Stat,
    Uid, chownat, fstat, mkdirat, openat, openat2, renameat, renameat_with, seek, statat, unlinkat,
};
use rustix::io::Errno;

const DIR_BUF_INITIAL: usize = 8192;
const DIR_BUF_MAX: usize = 1024 * 1024;
const REMOVE_BATCH_LIMIT: usize = 256;

/// Metadata for a file or directory inspected through [`ScopedRoot`].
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
    fn from_stat(stat: Stat) -> Self {
        Self {
            size: stat.st_size,
            raw_mode: stat.st_mode,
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
            if self.raw_mode & bit != 0 {
                out.push(char::from(ch));
            } else {
                out.push('-');
            }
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

/// An open directory handle beneath a [`ScopedRoot`].
pub struct ScopedDir {
    fd: OwnedFd,
    buf: Vec<u8>,
    pending: VecDeque<ScopedDirEntry>,
    eof: bool,
}

impl ScopedDir {
    fn new(fd: OwnedFd) -> Self {
        Self {
            fd,
            buf: Vec::with_capacity(DIR_BUF_INITIAL),
            pending: VecDeque::new(),
            eof: false,
        }
    }

    /// Reads up to `max_batch` entries (excluding `.` and `..`). Returns an
    /// empty `Vec` at EOF.
    pub fn read_batch(&mut self, max_batch: usize) -> io::Result<Vec<ScopedDirEntry>> {
        let limit = max_batch.max(1);
        while self.pending.len() < limit && !self.eof {
            self.fill_once()?;
        }
        let take = self.pending.len().min(limit);
        Ok(self.pending.drain(..take).collect())
    }

    /// Calls `lstat` on an entry directly inside this open directory.
    pub fn lstat_entry(&self, name: &CStr) -> io::Result<FileStat> {
        statat(&self.fd, name, AtFlags::SYMLINK_NOFOLLOW)
            .map(FileStat::from_stat)
            .map_err(io::Error::from)
    }

    fn fill_once(&mut self) -> io::Result<()> {
        loop {
            let can_grow = self.buf.capacity() < DIR_BUF_MAX;
            let mut saw_inval = false;
            let mut got_eof = false;
            {
                let mut raw = RawDir::new(&self.fd, self.buf.spare_capacity_mut());
                loop {
                    match raw.next() {
                        None => {
                            got_eof = true;
                            break;
                        }
                        Some(Err(Errno::INVAL)) if can_grow => {
                            saw_inval = true;
                            break;
                        }
                        Some(Err(err)) => return Err(io::Error::from(err)),
                        Some(Ok(entry)) => {
                            let bytes = entry.file_name().to_bytes();
                            if bytes != b"." && bytes != b".." {
                                self.pending.push_back(ScopedDirEntry {
                                    raw_name: entry.file_name().to_owned(),
                                    name: String::from_utf8_lossy(bytes).into_owned(),
                                    file_type: entry.file_type(),
                                });
                            }
                            if raw.is_buffer_empty() {
                                break;
                            }
                        }
                    }
                }
            }
            if saw_inval {
                let next_cap = (self.buf.capacity() * 2).min(DIR_BUF_MAX);
                self.buf.reserve(next_cap);
                continue;
            }
            if got_eof {
                self.eof = true;
            }
            return Ok(());
        }
    }
}

enum ParentFd<'a> {
    Root(BorrowedFd<'a>),
    Owned(OwnedFd),
}

impl ParentFd<'_> {
    fn as_fd(&self) -> BorrowedFd<'_> {
        match self {
            Self::Root(fd) => *fd,
            Self::Owned(fd) => fd.as_fd(),
        }
    }
}

/// An open directory descriptor confining all relative filesystem operations
/// beneath it using Linux `openat2(..., RESOLVE_BENEATH)`.
pub struct ScopedRoot {
    dir: OwnedFd,
    resolve: ResolveFlags,
}

impl ScopedRoot {
    /// Opens `root` as a directory descriptor.
    pub fn open(root: &Path) -> io::Result<Self> {
        let dir = openat(
            CWD,
            root,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(io::Error::from)?;
        // Everything is beneath `/`: there an absolute link leads to a place on offer.
        let resolve = if root == Path::new("/") {
            ResolveFlags::IN_ROOT
        } else {
            ResolveFlags::BENEATH
        };
        Ok(Self { dir, resolve })
    }

    /// Opens an existing file for reading with `O_NONBLOCK` so opening a FIFO
    /// never blocks the worker before `fstat` rejects non-regular files.
    pub fn open_file_read_nonblock(&self, rel: &str) -> io::Result<File> {
        let rel = normalize_rel(rel)?;
        let fd = openat2(
            &self.dir,
            rel,
            OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
            self.resolve,
        )
        .map_err(io::Error::from)?;
        Ok(File::from(fd))
    }

    /// Creates a new regular file exclusively (`O_CREAT | O_EXCL | O_RDWR`).
    pub fn open_file_create_excl(&self, rel: &str, perm: u32) -> io::Result<File> {
        let _ = split_parent(rel)?;
        let fd = openat2(
            &self.dir,
            rel,
            OFlags::RDWR | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC,
            Mode::from_bits_truncate(perm & 0o777),
            self.resolve,
        )
        .map_err(io::Error::from)?;
        Ok(File::from(fd))
    }

    /// Creates a new regular file exclusively for writing (`O_CREAT | O_EXCL | O_WRONLY`).
    pub fn open_file_create_excl_wronly(&self, rel: &str, perm: u32) -> io::Result<File> {
        let _ = split_parent(rel)?;
        let fd = openat2(
            &self.dir,
            rel,
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC,
            Mode::from_bits_truncate(perm & 0o777),
            self.resolve,
        )
        .map_err(io::Error::from)?;
        Ok(File::from(fd))
    }

    /// Creates or truncates a regular file beneath this root without following
    /// a final symlink (`O_WRONLY | O_CREAT | O_TRUNC | O_NOFOLLOW`).
    pub fn open_file_write_trunc(&self, rel: &str, perm: u32) -> io::Result<File> {
        let _ = split_parent(rel)?;
        let fd = openat2(
            &self.dir,
            rel,
            OFlags::WRONLY | OFlags::CREATE | OFlags::TRUNC | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::from_bits_truncate(perm & 0o777),
            self.resolve,
        )
        .map_err(io::Error::from)?;
        Ok(File::from(fd))
    }

    /// Opens a directory beneath this root for bounded listing/traversal.
    pub fn open_dir(&self, rel: &str) -> io::Result<ScopedDir> {
        let rel = normalize_rel(rel)?;
        let fd = openat2(
            &self.dir,
            rel,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
            self.resolve,
        )
        .map_err(io::Error::from)?;
        Ok(ScopedDir::new(fd))
    }

    /// Opens a directory beneath this root without following a final symlink.
    pub fn open_dir_nofollow(&self, rel: &str) -> io::Result<ScopedDir> {
        let rel = normalize_rel(rel)?;
        let fd = openat2(
            &self.dir,
            rel,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
            self.resolve,
        )
        .map_err(io::Error::from)?;
        Ok(ScopedDir::new(fd))
    }

    /// Returns metadata without following a final symlink.
    pub fn lstat(&self, rel: &str) -> io::Result<FileStat> {
        let rel = normalize_rel(rel)?;
        if rel == "." {
            return fstat(&self.dir)
                .map(FileStat::from_stat)
                .map_err(io::Error::from);
        }
        let (parent, name) = self.open_parent(rel)?;
        statat(parent.as_fd(), name, AtFlags::SYMLINK_NOFOLLOW)
            .map(FileStat::from_stat)
            .map_err(io::Error::from)
    }

    /// Returns metadata following symlinks that stay strictly beneath this root.
    pub fn stat(&self, rel: &str) -> io::Result<FileStat> {
        let rel = normalize_rel(rel)?;
        let fd = openat2(
            &self.dir,
            rel,
            OFlags::PATH | OFlags::CLOEXEC,
            Mode::empty(),
            self.resolve,
        )
        .map_err(io::Error::from)?;
        fstat(&fd).map(FileStat::from_stat).map_err(io::Error::from)
    }

    /// Creates a single directory beneath this root.
    pub fn mkdir(&self, rel: &str, perm: u32) -> io::Result<()> {
        let (parent, name) = self.open_parent(rel)?;
        mkdirat(parent.as_fd(), name, Mode::from_bits_truncate(perm & 0o777))
            .map_err(io::Error::from)
    }

    /// Creates `rel` and any missing parent directories beneath this root.
    pub fn mkdir_all(&self, rel: &str, perm: u32) -> io::Result<()> {
        let rel = normalize_rel(rel)?;
        if rel == "." {
            return Ok(());
        }
        let mode = Mode::from_bits_truncate(perm & 0o777);
        let mut current: Option<OwnedFd> = None;
        for part in rel.split('/') {
            if part.is_empty() || part == "." {
                continue;
            }
            if part == ".." {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "path escapes root",
                ));
            }
            let dir_fd = current.as_ref().map_or(self.dir.as_fd(), OwnedFd::as_fd);
            let next = match openat2(
                dir_fd,
                part,
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
                Mode::empty(),
                ResolveFlags::BENEATH,
            ) {
                Ok(fd) => fd,
                Err(Errno::NOENT) => {
                    match mkdirat(dir_fd, part, mode) {
                        Ok(()) | Err(Errno::EXIST) => {}
                        Err(err) => return Err(io::Error::from(err)),
                    }
                    openat2(
                        dir_fd,
                        part,
                        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
                        Mode::empty(),
                        ResolveFlags::BENEATH,
                    )
                    .map_err(io::Error::from)?
                }
                Err(err) => return Err(io::Error::from(err)),
            };
            current = Some(next);
        }
        Ok(())
    }

    /// Creates `dir` unless it is `.` or already an existing directory.
    pub fn mkdir_if_missing(&self, rel: &str, perm: u32) -> io::Result<()> {
        let rel = normalize_rel(rel)?;
        if rel == "." {
            return Ok(());
        }
        if let Ok(info) = self.stat(rel)
            && info.is_dir()
        {
            return Ok(());
        }
        self.mkdir_all(rel, perm)
    }

    /// Removes a single file, symlink, or empty directory beneath this root.
    pub fn remove(&self, rel: &str) -> io::Result<()> {
        let (parent, name) = self.open_parent(rel)?;
        match unlinkat(parent.as_fd(), name, AtFlags::empty()) {
            Ok(()) => Ok(()),
            Err(Errno::ISDIR | Errno::PERM) => {
                unlinkat(parent.as_fd(), name, AtFlags::REMOVEDIR).map_err(io::Error::from)
            }
            Err(err) => Err(io::Error::from(err)),
        }
    }

    /// Recursively removes `rel` beneath this root without following symlinks.
    pub fn remove_all(&self, rel: &str) -> io::Result<()> {
        let (parent, name) = self.open_parent(rel)?;
        let c_name = CString::new(name)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "invalid path name"))?;
        remove_all_at(parent.as_fd(), &c_name)
    }

    /// Gives `rel` to a user and a group. A symlink itself changes hands, not what it names.
    pub fn give_to(&self, rel: &str, uid: u32, gid: u32) -> io::Result<()> {
        let (parent, name) = self.open_parent(rel)?;
        let (uid, gid) = (Uid::from_raw(uid), Gid::from_raw(gid));
        let flags = AtFlags::SYMLINK_NOFOLLOW;
        chownat(parent.as_fd(), name, Some(uid), Some(gid), flags).map_err(io::Error::from)
    }

    /// Renames `old_rel` to `new_rel` within this root.
    pub fn rename(&self, old_rel: &str, new_rel: &str) -> io::Result<()> {
        let (old_parent, old_name) = self.open_parent(old_rel)?;
        let (new_parent, new_name) = self.open_parent(new_rel)?;
        renameat(old_parent.as_fd(), old_name, new_parent.as_fd(), new_name)
            .map_err(io::Error::from)
    }

    /// Renames `old_rel` to `new_rel` unless something has that name already.
    pub fn rename_new(&self, old_rel: &str, new_rel: &str) -> io::Result<()> {
        let (old_parent, old_name) = self.open_parent(old_rel)?;
        let (new_parent, new_name) = self.open_parent(new_rel)?;
        let (old_dir, new_dir) = (old_parent.as_fd(), new_parent.as_fd());
        match renameat_with(old_dir, old_name, new_dir, new_name, RenameFlags::NOREPLACE) {
            // Some file systems do not know the flag.
            Err(Errno::INVAL | Errno::NOSYS | Errno::OPNOTSUPP) => {}
            done => return done.map_err(io::Error::from),
        }
        match statat(new_dir, new_name, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(_) => Err(io::Error::from(Errno::EXIST)),
            Err(Errno::NOENT) => {
                renameat(old_dir, old_name, new_dir, new_name).map_err(io::Error::from)
            }
            Err(err) => Err(io::Error::from(err)),
        }
    }

    fn open_parent<'a>(&'a self, rel: &'a str) -> io::Result<(ParentFd<'a>, &'a str)> {
        let (parent_rel, name) = split_parent(rel)?;
        if parent_rel == "." {
            return Ok((ParentFd::Root(self.dir.as_fd()), name));
        }
        let fd = openat2(
            &self.dir,
            parent_rel,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
            self.resolve,
        )
        .map_err(io::Error::from)?;
        Ok((ParentFd::Owned(fd), name))
    }
}

fn remove_all_at(parent: BorrowedFd<'_>, name: &CStr) -> io::Result<()> {
    match unlinkat(parent, name, AtFlags::empty()) {
        Ok(()) | Err(Errno::NOENT) => return Ok(()),
        Err(Errno::ISDIR | Errno::PERM) => {}
        Err(err) => return Err(io::Error::from(err)),
    }
    let dir_fd = openat2(
        parent,
        name,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
        ResolveFlags::BENEATH,
    )
    .map_err(io::Error::from)?;
    let mut dir = ScopedDir::new(dir_fd);
    loop {
        let batch = dir.read_batch(REMOVE_BATCH_LIMIT)?;
        if batch.is_empty() {
            break;
        }
        for entry in &batch {
            remove_all_at(dir.fd.as_fd(), &entry.raw_name)?;
        }
        dir.pending.clear();
        dir.eof = false;
        let _ = seek(&dir.fd, SeekFrom::Start(0));
    }
    drop(dir);
    match unlinkat(parent, name, AtFlags::REMOVEDIR) {
        Ok(()) | Err(Errno::NOENT) => Ok(()),
        Err(err) => Err(io::Error::from(err)),
    }
}

fn normalize_rel(rel: &str) -> io::Result<&str> {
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
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "path escapes root",
        ));
    }
    Ok(rel)
}

fn split_parent(rel: &str) -> io::Result<(&str, &str)> {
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
#[path = "scoped_fs_tests.rs"]
mod tests;
