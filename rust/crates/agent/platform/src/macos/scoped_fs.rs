//! Root-scoped filesystem access for macOS using step-by-step `openat(2)`
//! traversal with `O_NOFOLLOW`, equivalent to Linux `openat2(RESOLVE_BENEATH)`
//! and Go's `os.Root`. Zero `unsafe` code.

use std::collections::VecDeque;
use std::ffi::{CStr, CString};
use std::fs::File;
use std::io;
use std::path::Path;

use rustix::fd::{AsFd, BorrowedFd, OwnedFd};
use rustix::fs::{
    AtFlags, CWD, Gid, Mode, OFlags, Uid, chownat, fstat, mkdirat, openat, readlinkat, renameat,
    statat, unlinkat,
};
use rustix::io::Errno;

pub use super::scoped_stat::{FileStat, ScopedDir, ScopedDirEntry};
use super::scoped_stat::{normalize_rel, split_parent};

const MAX_SYMLINK_HOPS: usize = 40;
const REMOVE_BATCH_LIMIT: usize = 256;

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
/// beneath it using step-by-step `openat(..., O_NOFOLLOW)` traversal.
pub struct ScopedRoot {
    dir: OwnedFd,
    allow_abs_links: bool,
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
        Ok(Self {
            dir,
            allow_abs_links: root == Path::new("/"),
        })
    }

    /// Opens an existing file for reading with `O_NONBLOCK` so opening a FIFO
    /// never blocks the worker before `fstat` rejects non-regular files.
    pub fn open_file_read_nonblock(&self, rel: &str) -> io::Result<File> {
        let fd = self.open_resolved(
            rel,
            OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
            true,
        )?;
        Ok(File::from(fd))
    }

    /// Creates a new regular file exclusively (`O_CREAT | O_EXCL | O_RDWR`).
    pub fn open_file_create_excl(&self, rel: &str, perm: u32) -> io::Result<File> {
        let (parent, name) = self.open_parent(rel)?;
        let fd = openat(
            parent.as_fd(),
            name.as_str(),
            OFlags::RDWR | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::from_bits_truncate((perm & 0o777) as u16),
        )
        .map_err(io::Error::from)?;
        Ok(File::from(fd))
    }

    /// Creates a new regular file exclusively for writing (`O_CREAT | O_EXCL | O_WRONLY`).
    pub fn open_file_create_excl_wronly(&self, rel: &str, perm: u32) -> io::Result<File> {
        let (parent, name) = self.open_parent(rel)?;
        let fd = openat(
            parent.as_fd(),
            name.as_str(),
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::from_bits_truncate((perm & 0o777) as u16),
        )
        .map_err(io::Error::from)?;
        Ok(File::from(fd))
    }

    /// Creates or truncates a regular file beneath this root without following
    /// a final symlink (`O_WRONLY | O_CREAT | O_TRUNC | O_NOFOLLOW`).
    pub fn open_file_write_trunc(&self, rel: &str, perm: u32) -> io::Result<File> {
        let (parent, name) = self.open_parent(rel)?;
        let fd = openat(
            parent.as_fd(),
            name.as_str(),
            OFlags::WRONLY | OFlags::CREATE | OFlags::TRUNC | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::from_bits_truncate((perm & 0o777) as u16),
        )
        .map_err(io::Error::from)?;
        Ok(File::from(fd))
    }

    /// Opens a directory beneath this root for bounded listing/traversal.
    pub fn open_dir(&self, rel: &str) -> io::Result<ScopedDir> {
        let fd = self.open_resolved(
            rel,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
            true,
        )?;
        ScopedDir::new(fd)
    }

    /// Opens a directory beneath this root without following a final symlink.
    pub fn open_dir_nofollow(&self, rel: &str) -> io::Result<ScopedDir> {
        let fd = self.open_resolved(
            rel,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
            false,
        )?;
        ScopedDir::new(fd)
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
        statat(parent.as_fd(), name.as_str(), AtFlags::SYMLINK_NOFOLLOW)
            .map(FileStat::from_stat)
            .map_err(io::Error::from)
    }

    /// Returns metadata following symlinks that stay strictly beneath this root.
    pub fn stat(&self, rel: &str) -> io::Result<FileStat> {
        let rel = normalize_rel(rel)?;
        if rel == "." {
            return fstat(&self.dir)
                .map(FileStat::from_stat)
                .map_err(io::Error::from);
        }
        let (parent, name) = self.resolve_final(rel, true)?;
        match name {
            None => fstat(parent.as_fd())
                .map(FileStat::from_stat)
                .map_err(io::Error::from),
            Some(leaf) => statat(parent.as_fd(), leaf.as_str(), AtFlags::SYMLINK_NOFOLLOW)
                .map(FileStat::from_stat)
                .map_err(io::Error::from),
        }
    }

    /// Creates a single directory beneath this root.
    pub fn mkdir(&self, rel: &str, perm: u32) -> io::Result<()> {
        let (parent, name) = self.open_parent(rel)?;
        mkdirat(
            parent.as_fd(),
            name.as_str(),
            Mode::from_bits_truncate((perm & 0o777) as u16),
        )
        .map_err(io::Error::from)
    }

    /// Creates `rel` and any missing parent directories beneath this root.
    pub fn mkdir_all(&self, rel: &str, perm: u32) -> io::Result<()> {
        let rel = normalize_rel(rel)?;
        if rel == "." {
            return Ok(());
        }
        let mode = Mode::from_bits_truncate((perm & 0o777) as u16);
        let mut current: Option<OwnedFd> = None;
        for part in rel.split('/') {
            if part.is_empty() || part == "." {
                continue;
            }
            if part == ".." {
                return Err(io::Error::from(Errno::XDEV));
            }
            let dir_fd = current.as_ref().map_or(self.dir.as_fd(), OwnedFd::as_fd);
            let next = match openat(
                dir_fd,
                part,
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
            ) {
                Ok(fd) => fd,
                Err(Errno::NOENT) => {
                    match mkdirat(dir_fd, part, mode) {
                        Ok(()) | Err(Errno::EXIST) => {}
                        Err(err) => return Err(io::Error::from(err)),
                    }
                    openat(
                        dir_fd,
                        part,
                        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                        Mode::empty(),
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
        match unlinkat(parent.as_fd(), name.as_str(), AtFlags::empty()) {
            Ok(()) => Ok(()),
            Err(Errno::ISDIR | Errno::PERM) => {
                unlinkat(parent.as_fd(), name.as_str(), AtFlags::REMOVEDIR).map_err(io::Error::from)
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
        chownat(
            parent.as_fd(),
            name.as_str(),
            Some(uid),
            Some(gid),
            AtFlags::SYMLINK_NOFOLLOW,
        )
        .map_err(io::Error::from)
    }

    /// Renames `old_rel` to `new_rel` within this root.
    pub fn rename(&self, old_rel: &str, new_rel: &str) -> io::Result<()> {
        let (old_parent, old_name) = self.open_parent(old_rel)?;
        let (new_parent, new_name) = self.open_parent(new_rel)?;
        renameat(
            old_parent.as_fd(),
            old_name.as_str(),
            new_parent.as_fd(),
            new_name.as_str(),
        )
        .map_err(io::Error::from)
    }

    /// Renames `old_rel` to `new_rel` unless something else has that name already. On most disks
    /// of a Mac `Notes.txt` finds `notes.txt`, which may still get its capital.
    pub fn rename_new(&self, old_rel: &str, new_rel: &str) -> io::Result<()> {
        let (old_parent, old_name) = self.open_parent(old_rel)?;
        let (new_parent, new_name) = self.open_parent(new_rel)?;
        let (old_dir, new_dir) = (old_parent.as_fd(), new_parent.as_fd());
        match statat(new_dir, new_name.as_str(), AtFlags::SYMLINK_NOFOLLOW) {
            Ok(there) => {
                let old = statat(old_dir, old_name.as_str(), AtFlags::SYMLINK_NOFOLLOW)?;
                let itself = (old.st_dev, old.st_ino) == (there.st_dev, there.st_ino)
                    && old_name.to_lowercase() == new_name.to_lowercase();
                if !itself {
                    return Err(io::Error::from(Errno::EXIST));
                }
            }
            Err(Errno::NOENT) => {}
            Err(err) => return Err(io::Error::from(err)),
        }
        renameat(old_dir, old_name.as_str(), new_dir, new_name.as_str()).map_err(io::Error::from)
    }

    fn open_resolved(
        &self,
        rel: &str,
        flags: OFlags,
        mode: Mode,
        follow_final: bool,
    ) -> io::Result<OwnedFd> {
        let rel = normalize_rel(rel)?;
        if rel == "." {
            return openat(&self.dir, ".", flags, mode).map_err(io::Error::from);
        }
        let (parent, name) = self.resolve_final(rel, follow_final)?;
        let target = name.as_deref().unwrap_or(".");
        let open_flags = if follow_final {
            flags | OFlags::NOFOLLOW
        } else {
            flags
        };
        openat(parent.as_fd(), target, open_flags, mode).map_err(io::Error::from)
    }

    fn open_parent(&self, rel: &str) -> io::Result<(ParentFd<'_>, String)> {
        let (parent_rel, name) = split_parent(rel)?;
        if parent_rel == "." {
            return Ok((ParentFd::Root(self.dir.as_fd()), name.to_owned()));
        }
        let dir = self.resolve_dir(parent_rel)?;
        Ok((dir, name.to_owned()))
    }

    fn resolve_dir(&self, rel: &str) -> io::Result<ParentFd<'_>> {
        let (parent, leaf) = self.resolve_final(rel, true)?;
        let Some(leaf) = leaf else {
            return Ok(parent);
        };
        let fd = openat(
            parent.as_fd(),
            leaf.as_str(),
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(io::Error::from)?;
        Ok(ParentFd::Owned(fd))
    }

    /// Walks `rel` component-by-component inside `self.dir` without escaping
    /// the root via `..` or symlinks.
    fn resolve_final(
        &self,
        rel: &str,
        follow_final: bool,
    ) -> io::Result<(ParentFd<'_>, Option<String>)> {
        let mut queue: VecDeque<String> = rel
            .split('/')
            .filter(|s| !s.is_empty() && *s != ".")
            .map(ToOwned::to_owned)
            .collect();
        let mut stack: Vec<OwnedFd> = Vec::new();
        let mut hops = 0usize;

        while let Some(part) = queue.pop_front() {
            if part == ".." {
                if stack.pop().is_none() {
                    if self.allow_abs_links {
                        continue;
                    }
                    return Err(io::Error::from(Errno::XDEV));
                }
                continue;
            }
            let is_last = queue.is_empty();
            let cur = stack.last().map_or(self.dir.as_fd(), OwnedFd::as_fd);
            if is_last && !follow_final {
                return Ok((stack_parent(&self.dir, stack), Some(part)));
            }
            let info = match statat(cur, part.as_str(), AtFlags::SYMLINK_NOFOLLOW) {
                Ok(stat) => FileStat::from_stat(stat),
                Err(Errno::NOENT) if is_last => {
                    return Ok((stack_parent(&self.dir, stack), Some(part)));
                }
                Err(err) => return Err(io::Error::from(err)),
            };
            if info.is_symlink() {
                hops += 1;
                if hops > MAX_SYMLINK_HOPS {
                    return Err(io::Error::from(Errno::LOOP));
                }
                let raw = readlinkat(cur, part.as_str(), Vec::new()).map_err(io::Error::from)?;
                let target = raw.to_string_lossy();
                if target.starts_with('/') {
                    if !self.allow_abs_links {
                        return Err(io::Error::from(Errno::XDEV));
                    }
                    stack.clear();
                }
                let expanded: Vec<String> = target
                    .split('/')
                    .filter(|s| !s.is_empty() && *s != ".")
                    .map(ToOwned::to_owned)
                    .collect();
                for seg in expanded.into_iter().rev() {
                    queue.push_front(seg);
                }
                continue;
            }
            if is_last {
                return Ok((stack_parent(&self.dir, stack), Some(part)));
            }
            let next = openat(
                cur,
                part.as_str(),
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
            )
            .map_err(io::Error::from)?;
            stack.push(next);
        }
        Ok((stack_parent(&self.dir, stack), None))
    }
}

fn stack_parent(root: &OwnedFd, mut stack: Vec<OwnedFd>) -> ParentFd<'_> {
    match stack.pop() {
        Some(fd) => ParentFd::Owned(fd),
        None => ParentFd::Root(root.as_fd()),
    }
}

fn remove_all_at(parent: BorrowedFd<'_>, name: &CStr) -> io::Result<()> {
    match unlinkat(parent, name, AtFlags::empty()) {
        Ok(()) | Err(Errno::NOENT) => return Ok(()),
        Err(Errno::ISDIR | Errno::PERM) => {}
        Err(err) => return Err(io::Error::from(err)),
    }
    let dir_fd = openat(
        parent,
        name,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(io::Error::from)?;
    let mut dir = ScopedDir::new(dir_fd)?;
    loop {
        let batch = dir.read_batch(REMOVE_BATCH_LIMIT)?;
        if batch.is_empty() {
            break;
        }
        let fd = dir.fd()?;
        for entry in &batch {
            remove_all_at(fd, &entry.raw_name)?;
        }
        dir.rewind();
    }
    drop(dir);
    match unlinkat(parent, name, AtFlags::REMOVEDIR) {
        Ok(()) | Err(Errno::NOENT) => Ok(()),
        Err(err) => Err(io::Error::from(err)),
    }
}
