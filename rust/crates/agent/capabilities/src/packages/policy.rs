//! Package-name validation shared by package-manager operations, ported from
//! Go's `internal/agentcore/packagepolicy/package_names.go`.

use std::collections::HashSet;

/// Bounds the amount of work a single remote request can enqueue and is
/// checked before duplicate entries are removed.
pub(crate) const MAX_PACKAGE_COUNT: usize = 128;

/// Bounds each package-manager argument in bytes.
pub(crate) const MAX_PACKAGE_NAME_BYTES: usize = 128;

/// Trims surrounding whitespace, validates every package token, and removes
/// exact duplicates while preserving request order. An empty slice is valid
/// because upgrade requests use it to mean "all packages".
pub(crate) fn normalize_and_validate(packages: &[String]) -> Result<Vec<String>, String> {
    if packages.len() > MAX_PACKAGE_COUNT {
        return Err(format!(
            "package list exceeds the maximum of {MAX_PACKAGE_COUNT} entries"
        ));
    }

    let mut seen = HashSet::with_capacity(packages.len());
    let mut normalized = Vec::with_capacity(packages.len());
    for (index, raw) in packages.iter().enumerate() {
        if raw.chars().any(char::is_control) {
            return Err(format!(
                "package entry {} contains a control character",
                index + 1
            ));
        }

        let name = raw.trim();
        if name.is_empty() {
            return Err(format!("package entry {} is empty", index + 1));
        }
        if name.len() > MAX_PACKAGE_NAME_BYTES {
            return Err(format!(
                "package entry {} exceeds {MAX_PACKAGE_NAME_BYTES} bytes",
                index + 1
            ));
        }
        if name.starts_with('-') {
            return Err(format!("package {name:?} must not begin with a hyphen"));
        }
        if !valid_package_name(name) {
            return Err(format!(
                "package {name:?} includes unsupported characters or path segments"
            ));
        }

        if seen.insert(name.to_owned()) {
            normalized.push(name.to_owned());
        }
    }
    Ok(normalized)
}

fn valid_package_name(name: &str) -> bool {
    for (index, byte) in name.bytes().enumerate() {
        if index == 0 {
            if !byte.is_ascii_alphanumeric() && byte != b'@' {
                return false;
            }
            continue;
        }
        if !byte.is_ascii_alphanumeric()
            && !matches!(
                byte,
                b'@' | b'+' | b'.' | b'_' | b':' | b'/' | b'=' | b'~' | b'-'
            )
        {
            return false;
        }
    }

    // Slash-delimited names are needed for Homebrew taps and scoped/npm-style
    // packages, but filesystem/URL-shaped tokens are not package identifiers.
    for segment in name.split('/') {
        if segment.is_empty() || segment == "." || segment == ".." {
            return false;
        }
    }
    !name.contains(":/")
}
