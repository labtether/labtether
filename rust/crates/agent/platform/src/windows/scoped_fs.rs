//! Root-scoped filesystem access for Windows with canonical boundary checks
//! and symlink/junction confinement. Pure safe Rust (`#![forbid(unsafe_code)]`).

use std::collections::VecDeque;
use std::ffi::{CStr, CString};
use std::fs::{self, File, Metadata, OpenOptions};
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

/// Metadata for a file or directory inspected through [`ScopedRoot`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileStat {
    pub size: i64,
    pub raw_mode: u32,
    pub is_dir_flag: bool,
    pub is_regular_flag: bool,
    pub is_symlink_flag: bool,
    pub mtime_sec: i64,
    pub uid: u32,
    pub gid: u32,
}

impl FileStat {
    fn from_meta(meta: &Metadata) -> Self {
        let ft = meta.file_type();
        let is_symlink_flag = ft.is_symlink();
        let is_dir_flag = !is_symlink_flag && ft.is_dir();
        let is_regular_flag = !is_symlink_flag && ft.is_file();
        let readonly = meta.permissions().readonly();
        let perm = if is_dir_flag {
            if readonly { 0o555 } else { 0o755 }
        } else if readonly {
            0o444
        } else {
            0o644
        };
        let mtime_sec = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
            .unwrap_or(0);
        Self {
            size: i64::try_from(meta.len()).unwrap_or(i64::MAX),
            raw_mode: perm,
            is_dir_flag,
            is_regular_flag,
            is_symlink_flag,
            mtime_sec,
            uid: 0,
            gid: 0,
        }
    }

    /// Reads metadata from an already-opened file handle.
    pub fn from_file(file: &File) -> io::Result<Self> {
        file.metadata().map(|m| Self::from_meta(&m))
    }

    pub fn is_dir(&self) -> bool {
        self.is_dir_flag
    }

    pub fn is_regular(&self) -> bool {
        self.is_regular_flag
    }

    pub fn is_symlink(&self) -> bool {
        self.is_symlink_flag
    }

    pub fn perm(&self) -> u32 {
        self.raw_mode & 0o777
    }

    /// Formats the mode similarly to Go's `io/fs.FileMode.String()`.
    pub fn go_mode_string(&self) -> String {
        let mut out = String::with_capacity(10);
        if self.is_dir_flag {
            out.push('d');
        } else if self.is_symlink_flag {
            out.push('L');
        } else {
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
}

/// An open directory listing handle beneath a [`ScopedRoot`].
pub struct ScopedDir {
    dir_path: PathBuf,
    entries: VecDeque<ScopedDirEntry>,
}

impl ScopedDir {
    fn open(dir_path: PathBuf) -> io::Result<Self> {
        let mut entries = VecDeque::new();
        for entry in fs::read_dir(&dir_path)? {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.is_empty() || name == "." || name == ".." {
                continue;
            }
            let Ok(raw_name) = CString::new(name.as_str()) else {
                continue;
            };
            entries.push_back(ScopedDirEntry { raw_name, name });
        }
        Ok(Self { dir_path, entries })
    }

    pub fn read_batch(&mut self, max_batch: usize) -> io::Result<Vec<ScopedDirEntry>> {
        let limit = max_batch.max(1);
        let take = self.entries.len().min(limit);
        Ok(self.entries.drain(..take).collect())
    }

    pub fn lstat_entry(&self, name: &CStr) -> io::Result<FileStat> {
        let name = name
            .to_str()
            .map_err(|_| io::Error::new(ErrorKind::InvalidInput, "invalid entry name"))?;
        let meta = fs::symlink_metadata(self.dir_path.join(name))?;
        Ok(FileStat::from_meta(&meta))
    }
}

/// Converts a canonical slash-rooted Windows wire path (`/C:/Users/demo` or
/// `/C:`) to a native Windows path (`C:\Users\demo` or `C:\`). Native Windows
/// paths pass through unchanged.
pub fn to_windows_os_path(path: &Path) -> PathBuf {
    let Some(raw) = path.to_str() else {
        return path.to_path_buf();
    };
    let bytes = raw.as_bytes();
    if bytes.len() >= 3 && bytes[0] == b'/' && bytes[1].is_ascii_alphabetic() && bytes[2] == b':' {
        let drive = char::from(bytes[1]).to_ascii_uppercase();
        let rest = raw[3..].trim_start_matches('/').replace('/', "\\");
        return if rest.is_empty() {
            PathBuf::from(format!("{drive}:\\"))
        } else {
            PathBuf::from(format!("{drive}:\\{rest}"))
        };
    }
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        let rest = raw[2..].trim_start_matches(['/', '\\']).replace('/', "\\");
        let drive = char::from(bytes[0]).to_ascii_uppercase();
        return if rest.is_empty() {
            PathBuf::from(format!("{drive}:\\"))
        } else {
            PathBuf::from(format!("{drive}:\\{rest}"))
        };
    }
    path.to_path_buf()
}

/// Whether both paths are the same file and only upper and lower case of its name change. Windows
/// finds `Notes.txt` under `notes.txt` too, so the new name looks taken by the file itself.
fn only_case_differs(old: &Path, new: &Path) -> bool {
    let lower = |path: &Path| path.to_string_lossy().to_lowercase();
    old != new
        && lower(old) == lower(new)
        && matches!((fs::canonicalize(old), fs::canonicalize(new)), (Ok(a), Ok(b)) if a == b)
}

/// Confines relative filesystem operations strictly beneath a canonicalized
/// root directory on Windows.
pub struct ScopedRoot {
    canonical_root: PathBuf,
}

impl ScopedRoot {
    /// Opens and canonicalizes `root`, verifying it is a directory.
    pub fn open(root: &Path) -> io::Result<Self> {
        let os_root = to_windows_os_path(root);
        let canonical = fs::canonicalize(&os_root)?;
        let meta = fs::metadata(&canonical)?;
        if !meta.is_dir() {
            return Err(io::Error::new(
                ErrorKind::NotADirectory,
                "root is not a directory",
            ));
        }
        Ok(Self {
            canonical_root: canonical,
        })
    }

    pub fn open_file_read_nonblock(&self, rel: &str) -> io::Result<File> {
        let target = self.resolve_existing(rel, true)?;
        if fs::metadata(&target)?.is_dir() {
            return Err(io::Error::from(ErrorKind::IsADirectory));
        }
        OpenOptions::new().read(true).open(target)
    }

    pub fn open_file_create_excl(&self, rel: &str, _perm: u32) -> io::Result<File> {
        let target = self.resolve_target_parent(rel)?;
        OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(target)
    }

    pub fn open_file_create_excl_wronly(&self, rel: &str, _perm: u32) -> io::Result<File> {
        let target = self.resolve_target_parent(rel)?;
        OpenOptions::new().write(true).create_new(true).open(target)
    }

    pub fn open_file_write_trunc(&self, rel: &str, _perm: u32) -> io::Result<File> {
        let target = self.resolve_target_parent(rel)?;
        if let Ok(meta) = fs::symlink_metadata(&target)
            && meta.file_type().is_symlink()
        {
            return Err(io::Error::new(
                ErrorKind::PermissionDenied,
                "refusing to write through symlink",
            ));
        }
        OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(target)
    }

    pub fn open_dir(&self, rel: &str) -> io::Result<ScopedDir> {
        let target = self.resolve_existing(rel, true)?;
        ScopedDir::open(target)
    }

    pub fn open_dir_nofollow(&self, rel: &str) -> io::Result<ScopedDir> {
        let target = self.resolve_existing(rel, false)?;
        let meta = fs::symlink_metadata(&target)?;
        if meta.file_type().is_symlink() {
            return Err(io::Error::new(
                ErrorKind::PermissionDenied,
                "refusing to follow directory symlink",
            ));
        }
        ScopedDir::open(target)
    }

    pub fn lstat(&self, rel: &str) -> io::Result<FileStat> {
        let rel = normalize_rel(rel)?;
        if rel == "." {
            return fs::metadata(&self.canonical_root).map(|m| FileStat::from_meta(&m));
        }
        let target = self.resolve_target_parent(rel)?;
        fs::symlink_metadata(&target).map(|m| FileStat::from_meta(&m))
    }

    pub fn stat(&self, rel: &str) -> io::Result<FileStat> {
        let target = self.resolve_existing(rel, true)?;
        fs::metadata(&target).map(|m| FileStat::from_meta(&m))
    }

    pub fn mkdir(&self, rel: &str, _perm: u32) -> io::Result<()> {
        let target = self.resolve_target_parent(rel)?;
        fs::create_dir(target)
    }

    pub fn mkdir_all(&self, rel: &str, _perm: u32) -> io::Result<()> {
        let rel = normalize_rel(rel)?;
        if rel == "." {
            return Ok(());
        }
        let mut current = self.canonical_root.clone();
        for part in rel.split('/') {
            if part.is_empty() || part == "." {
                continue;
            }
            let next = current.join(part);
            match fs::symlink_metadata(&next) {
                Ok(meta) => {
                    if meta.file_type().is_symlink() {
                        let resolved = fs::canonicalize(&next)?;
                        self.ensure_inside(&resolved)?;
                        current = resolved;
                    } else if meta.is_dir() {
                        current = next;
                    } else {
                        return Err(io::Error::new(
                            ErrorKind::NotADirectory,
                            "parent is not a directory",
                        ));
                    }
                }
                Err(err) if err.kind() == ErrorKind::NotFound => {
                    fs::create_dir(&next)?;
                    current = next;
                }
                Err(err) => return Err(err),
            }
        }
        Ok(())
    }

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

    pub fn remove(&self, rel: &str) -> io::Result<()> {
        let target = self.resolve_target_parent(rel)?;
        let meta = fs::symlink_metadata(&target)?;
        if meta.file_type().is_dir() && !meta.file_type().is_symlink() {
            fs::remove_dir(target)
        } else {
            fs::remove_file(target)
        }
    }

    pub fn remove_all(&self, rel: &str) -> io::Result<()> {
        let target = self.resolve_target_parent(rel)?;
        let meta = match fs::symlink_metadata(&target) {
            Ok(meta) => meta,
            Err(err) if err.kind() == ErrorKind::NotFound => return Ok(()),
            Err(err) => return Err(err),
        };
        if meta.file_type().is_symlink() {
            return fs::remove_file(&target).or_else(|_| fs::remove_dir(&target));
        }
        if meta.file_type().is_dir() {
            remove_dir_safe(&target)
        } else {
            fs::remove_file(&target)
        }
    }

    pub fn give_to(&self, _rel: &str, _uid: u32, _gid: u32) -> io::Result<()> {
        Ok(())
    }

    pub fn rename(&self, old_rel: &str, new_rel: &str) -> io::Result<()> {
        let old_target = self.resolve_target_parent(old_rel)?;
        let new_target = self.resolve_target_parent(new_rel)?;
        fs::rename(old_target, new_target)
    }

    pub fn rename_new(&self, old_rel: &str, new_rel: &str) -> io::Result<()> {
        let old_target = self.resolve_target_parent(old_rel)?;
        let new_target = self.resolve_target_parent(new_rel)?;
        if fs::symlink_metadata(&new_target).is_ok() && !only_case_differs(&old_target, &new_target)
        {
            return Err(io::Error::from(ErrorKind::AlreadyExists));
        }
        fs::rename(old_target, new_target)
    }

    fn ensure_inside(&self, canonical: &Path) -> io::Result<()> {
        if canonical.starts_with(&self.canonical_root) {
            Ok(())
        } else {
            Err(io::Error::new(
                ErrorKind::CrossesDevices,
                "path escapes root",
            ))
        }
    }

    fn walk_parents(&self, parent_rel: &str) -> io::Result<PathBuf> {
        let mut current = self.canonical_root.clone();
        if parent_rel == "." {
            return Ok(current);
        }
        for part in parent_rel.split('/') {
            if part.is_empty() || part == "." {
                continue;
            }
            let next = current.join(part);
            let meta = fs::symlink_metadata(&next)?;
            if meta.file_type().is_symlink() {
                let resolved = fs::canonicalize(&next)?;
                self.ensure_inside(&resolved)?;
                current = resolved;
            } else {
                current = next;
            }
        }
        Ok(current)
    }

    fn resolve_target_parent(&self, rel: &str) -> io::Result<PathBuf> {
        let (parent_rel, name) = split_parent(rel)?;
        let parent = self.walk_parents(parent_rel)?;
        Ok(parent.join(name))
    }

    fn resolve_existing(&self, rel: &str, follow_final: bool) -> io::Result<PathBuf> {
        let rel = normalize_rel(rel)?;
        if rel == "." {
            return Ok(self.canonical_root.clone());
        }
        let target = self.resolve_target_parent(rel)?;
        if follow_final {
            let resolved = fs::canonicalize(&target)?;
            self.ensure_inside(&resolved)?;
            Ok(resolved)
        } else {
            let _ = fs::symlink_metadata(&target)?;
            Ok(target)
        }
    }
}

fn remove_dir_safe(dir: &Path) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let meta = fs::symlink_metadata(&path)?;
        if meta.file_type().is_symlink() {
            let _ = fs::remove_file(&path).or_else(|_| fs::remove_dir(&path));
        } else if meta.file_type().is_dir() {
            remove_dir_safe(&path)?;
        } else {
            fs::remove_file(&path)?;
        }
    }
    fs::remove_dir(dir)
}

fn normalize_rel(rel: &str) -> io::Result<&str> {
    if rel.as_bytes().contains(&0) {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "path contains NUL byte",
        ));
    }
    if rel.is_empty() || rel == "." {
        return Ok(".");
    }
    if rel.starts_with('/') || rel.contains(['\\', ':']) {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "path must be relative to root",
        ));
    }
    if rel.split('/').any(|part| part == "..") {
        return Err(io::Error::new(
            ErrorKind::CrossesDevices,
            "path escapes root",
        ));
    }
    Ok(rel)
}

fn split_parent(rel: &str) -> io::Result<(&str, &str)> {
    let rel = normalize_rel(rel)?.trim_end_matches('/');
    if rel.is_empty() || rel == "." {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "cannot operate on root directory itself",
        ));
    }
    match rel.rsplit_once('/') {
        Some((parent, name)) if !name.is_empty() && name != "." && name != ".." => {
            Ok((if parent.is_empty() { "." } else { parent }, name))
        }
        None if rel != "." && rel != ".." => Ok((".", rel)),
        _ => Err(io::Error::new(
            ErrorKind::InvalidInput,
            "invalid relative path",
        )),
    }
}
