//! File manager root scope, path expansion, and `ScopedRoot` opening.
//! Ported from Go's `internal/agentcore/files/{scope.go,paths.go}` for Linux.

use std::fs;
#[cfg(unix)]
use std::os::unix::fs::DirBuilderExt;
use std::path::Path;

use labtether_agent_core::fsutil;
use labtether_agent_platform::process::current_user_account;
use labtether_agent_platform::scoped_fs::ScopedRoot;

/// Allowed directory scope for file operations (`base` for `""` and relative
/// paths, `home` for `"~"`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileScope {
    pub base: String,
    pub home: String,
}

/// An operator path opened beneath the allowed root that contains it.
pub struct ScopedPath {
    pub root: ScopedRoot,
    pub base: String,
    pub rel: String,
    pub display: String,
}

impl FileScope {
    pub fn new(mode: &str) -> Self {
        let home = resolve_agent_file_home_dir();
        let base = resolve_file_base_dir_with_home(mode, &home);
        Self { base, home }
    }

    /// Expands `""` to `base`, `"~"` / `"~/..."` to `home`, and relative paths
    /// under `base`, then lexically cleans the result identically to Go's
    /// `filepath.Clean`. On Windows, drive paths (`C:\foo` or `C:/foo`) are
    /// normalized into canonical slash-rooted form (`/C:/foo`).
    pub fn expand(&self, raw_path: &str) -> Result<String, String> {
        let mut path = if raw_path.is_empty() {
            self.base.clone()
        } else {
            normalize_input_path(raw_path)
        };
        if is_home_relative(&path) {
            let home = if self.home.is_empty() {
                resolve_agent_file_home_dir()
            } else {
                self.home.clone()
            };
            if home.is_empty() {
                return Err("cannot resolve home directory".to_owned());
            }
            let suffix = path.strip_prefix('~').unwrap_or("");
            path = join_clean(&home, suffix.trim_start_matches('/'));
        }
        if !path.starts_with('/') {
            path = join_clean(&self.base, &path);
        }
        Ok(clean_path(&path))
    }

    /// Returns `(base, rel)` when `display` lies within `self.base`.
    pub fn root_for(&self, display: &str) -> Option<(String, String)> {
        let base = clean_path(&self.base);
        let rel = relative_path(&base, display)?;
        Some((base, rel))
    }

    /// Opens a kernel-enforced [`ScopedRoot`] for `raw_path`.
    pub fn open(&self, raw_path: &str) -> Result<ScopedPath, String> {
        let display = self.expand(raw_path)?;
        let Some((base, rel)) = self.root_for(&display) else {
            return Err(format!(
                "path {} is outside the allowed base directory",
                quote_path(&display)
            ));
        };
        let root =
            ScopedRoot::open(Path::new(&base)).map_err(|err| format!("open file root: {err}"))?;
        Ok(ScopedPath {
            root,
            base,
            rel,
            display,
        })
    }
}

fn is_home_relative(path: &str) -> bool {
    path == "~" || path.starts_with("~/")
}

/// Converts an OS path into the canonical slash-rooted wire display form
/// (`/home/demo` on Unix, `/C:/Users/demo` on Windows).
pub fn os_path_to_display(path: &Path) -> String {
    normalize_input_path(&path.to_string_lossy())
}

fn normalize_input_path(raw: &str) -> String {
    #[cfg(windows)]
    {
        let slashed = raw.replace('\\', "/");
        let bytes = slashed.as_bytes();
        if bytes.len() >= 3
            && bytes[0] == b'/'
            && bytes[1].is_ascii_alphabetic()
            && bytes[2] == b':'
        {
            let drive = char::from(bytes[1]).to_ascii_uppercase();
            let rest = slashed[3..].trim_start_matches('/');
            return if rest.is_empty() {
                format!("/{drive}:")
            } else {
                clean_path(&format!("/{drive}:/{rest}"))
            };
        }
        if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
            let drive = char::from(bytes[0]).to_ascii_uppercase();
            let rest = slashed[2..].trim_start_matches('/');
            return if rest.is_empty() {
                format!("/{drive}:")
            } else {
                clean_path(&format!("/{drive}:/{rest}"))
            };
        }
        slashed
    }
    #[cfg(not(windows))]
    {
        raw.to_owned()
    }
}

#[cfg(windows)]
fn full_root_display() -> String {
    let drive = std::env::var("SystemDrive")
        .ok()
        .and_then(|v| {
            let trimmed = v.trim();
            let b = trimmed.as_bytes();
            (b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':')
                .then(|| char::from(b[0]).to_ascii_uppercase())
        })
        .unwrap_or('C');
    format!("/{drive}:")
}

#[cfg(not(windows))]
fn full_root_display() -> String {
    "/".to_owned()
}

/// Resolves the agent's effective home directory, matching Go's
/// `ResolveAgentFileHomeDir`.
pub fn resolve_agent_file_home_dir() -> String {
    let process_home = current_user_account()
        .1
        .filter(|p| !p.as_os_str().is_empty());
    if let Some(ref home) = process_home
        && is_writable_directory(home)
    {
        return clean_path(&os_path_to_display(home));
    }

    let staging = std::env::temp_dir().join("labtether-agent-home");
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    builder.mode(0o750);
    if builder.create(&staging).is_ok() && is_writable_directory(&staging) {
        return clean_path(&os_path_to_display(&staging));
    }

    if let Ok(cwd) = std::env::current_dir()
        && is_writable_directory(&cwd)
    {
        return clean_path(&os_path_to_display(&cwd));
    }

    if let Some(home) = process_home {
        return clean_path(&os_path_to_display(&home));
    }

    full_root_display()
}

/// Resolves the file base directory for `mode` (`"full"` -> system root, else `home`).
pub fn resolve_file_base_dir_with_home(file_root_mode: &str, home_dir: &str) -> String {
    let mode = file_root_mode.trim().to_ascii_lowercase();
    if mode == "full" {
        return full_root_display();
    }
    if !home_dir.is_empty() {
        return clean_path(&normalize_input_path(home_dir));
    }
    if let Ok(cwd) = std::env::current_dir() {
        let s = os_path_to_display(&cwd);
        if !s.is_empty() {
            return clean_path(&s);
        }
    }
    full_root_display()
}

/// Reports whether `path` is an existing writable directory by creating and
/// immediately removing a temporary probe file inside it.
pub fn is_writable_directory(path: &Path) -> bool {
    if path.as_os_str().is_empty() {
        return false;
    }
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    if !meta.is_dir() {
        return false;
    }
    let Ok((probe_path, probe_file)) =
        fsutil::create_temp_file(path, ".labtether-write-check-", 0o600)
    else {
        return false;
    };
    drop(probe_file);
    let _ = fs::remove_file(probe_path);
    true
}

/// Quotes `path` in double quotes, replacing non-printable characters with
/// U+FFFD so error messages cannot be broken by control characters.
pub fn quote_path(path: &str) -> String {
    let mut out = String::with_capacity(path.len() + 2);
    out.push('"');
    for ch in path.chars() {
        if ch == ' ' || (!ch.is_control() && !ch.is_whitespace()) {
            out.push(ch);
        } else {
            out.push('\u{FFFD}');
        }
    }
    out.push('"');
    out
}

/// Lexical Unix path cleaning matching Go's `filepath.Clean`.
pub fn clean_path(path: &str) -> String {
    if path.is_empty() {
        return ".".to_owned();
    }
    let rooted = path.starts_with('/');
    let mut parts: Vec<&str> = Vec::new();
    for seg in path.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                if let Some(last) = parts.last()
                    && *last != ".."
                {
                    parts.pop();
                } else if !rooted {
                    parts.push("..");
                }
            }
            other => parts.push(other),
        }
    }
    if rooted {
        if parts.is_empty() {
            "/".to_owned()
        } else {
            format!("/{}", parts.join("/"))
        }
    } else if parts.is_empty() {
        ".".to_owned()
    } else {
        parts.join("/")
    }
}

/// Joins two Unix path fragments and lexically cleans the result.
pub fn join_clean(base: &str, rel: &str) -> String {
    if rel.is_empty() || rel == "." {
        return clean_path(base);
    }
    if base.is_empty() || base == "." {
        return clean_path(rel);
    }
    clean_path(&format!("{base}/{rel}"))
}

/// Returns the parent directory of a cleaned relative or absolute path,
/// matching Go's `filepath.Dir`.
pub fn path_dir(path: &str) -> String {
    let cleaned = clean_path(path);
    if cleaned == "/" {
        return "/".to_owned();
    }
    match cleaned.rsplit_once('/') {
        Some(("", _)) => "/".to_owned(),
        Some((parent, _)) => clean_path(parent),
        None => ".".to_owned(),
    }
}

/// Returns the final component of `path`, matching Go's `filepath.Base`.
pub fn path_base(path: &str) -> &str {
    let trimmed = path.trim_end_matches('/');
    if trimmed.is_empty() {
        return if path.starts_with('/') { "/" } else { "." };
    }
    match trimmed.rsplit_once('/') {
        Some((_, name)) => name,
        None => trimmed,
    }
}

/// Returns `path` relative to `base` when `path` is equal to or strictly
/// beneath `base` (both treated lexically). Returns `None` if `path` escapes
/// `base` or mixes relative/absolute paths.
pub fn relative_path(base: &str, path: &str) -> Option<String> {
    let base = clean_path(base);
    let path = clean_path(path);
    if base.starts_with('/') != path.starts_with('/') {
        return None;
    }
    if base == path {
        return Some(".".to_owned());
    }
    if base == "/" {
        let trimmed = path.trim_start_matches('/');
        return Some(if trimmed.is_empty() {
            ".".to_owned()
        } else {
            trimmed.to_owned()
        });
    }
    if base == "." {
        if path == ".." || path.starts_with("../") {
            return None;
        }
        return Some(path);
    }
    let prefix = format!("{base}/");
    path.strip_prefix(&prefix).map(ToOwned::to_owned)
}

/// Reports whether `path` is equal to or lexically within `base_dir`.
pub fn path_within_base_dir(base_dir: &str, path: &str) -> bool {
    relative_path(base_dir, path).is_some()
}
