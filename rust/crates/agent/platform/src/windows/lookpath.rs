//! Go-compatible `exec.LookPath` for Windows: resolves bare program names
//! through `PATH` and `PATHEXT` while refusing matches from relative entries.

use std::path::{Path, PathBuf};

/// Why [`look_path`] found no program, in Go's terms.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LookPathError {
    /// `exec.ErrNotFound`: no entry of the search path holds the program.
    NotFound,
    /// `exec.ErrDot`: the first match came through a relative entry.
    RelativeToCurrentDir,
}

const DEFAULT_PATHEXT: &[&str] = &[".exe", ".cmd", ".bat", ".com"];

fn path_extensions() -> Vec<String> {
    let raw = std::env::var("PATHEXT").unwrap_or_default();
    let mut exts: Vec<String> = raw
        .split(';')
        .map(str::trim)
        .filter(|ext| !ext.is_empty())
        .map(|ext| {
            let lower = ext.to_ascii_lowercase();
            if lower.starts_with('.') {
                lower
            } else {
                format!(".{lower}")
            }
        })
        .collect();
    if exts.is_empty() {
        exts.extend(DEFAULT_PATHEXT.iter().map(|s| (*s).to_owned()));
    }
    exts
}

fn find_in_dir(dir: &Path, name: &str, exts: &[String]) -> Option<PathBuf> {
    let lower = name.to_ascii_lowercase();
    let has_ext = exts.iter().any(|ext| lower.ends_with(ext));
    if has_ext {
        let exact = dir.join(name);
        if std::fs::metadata(&exact).is_ok_and(|meta| !meta.is_dir()) {
            return Some(exact);
        }
    }
    for ext in exts {
        let candidate = dir.join(format!("{name}{ext}"));
        if std::fs::metadata(&candidate).is_ok_and(|meta| !meta.is_dir()) {
            return Some(candidate);
        }
    }
    if !has_ext {
        let exact = dir.join(name);
        if std::fs::metadata(&exact).is_ok_and(|meta| !meta.is_dir()) {
            return Some(exact);
        }
    }
    None
}

fn is_windows_abs_dir(dir: &str) -> bool {
    let bytes = dir.as_bytes();
    (bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'\\' | b'/'))
        || dir.starts_with(r"\\")
        || Path::new(dir).is_absolute()
}

/// Resolves a bare command name across semicolon-separated `search_path`
/// entries on Windows. Refuses relative `PATH` entries (`ErrDot`).
pub fn look_path(name: &str, search_path: &str) -> Result<PathBuf, LookPathError> {
    if name.is_empty() || name.contains(['/', '\\']) {
        return Err(LookPathError::NotFound);
    }
    let exts = path_extensions();
    for raw_dir in search_path.split(';') {
        let dir = raw_dir.trim().trim_matches('"');
        if dir.is_empty() {
            continue;
        }
        if let Some(found) = find_in_dir(Path::new(dir), name, &exts) {
            if !is_windows_abs_dir(dir) {
                return Err(LookPathError::RelativeToCurrentDir);
            }
            return Ok(found);
        }
    }
    Err(LookPathError::NotFound)
}

/// True when `name` is found in an absolute `PATH` directory on Windows.
pub fn command_exists(name: &str, search_path: &str) -> bool {
    !name.is_empty() && !name.contains(['/', '\\']) && look_path(name, search_path).is_ok()
}
