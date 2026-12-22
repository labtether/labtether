//! Version numbers as people and releases write them, with or without the `v` of a tag.

use semver::Version;

const MAX_VERSION_BYTES: usize = 64;

/// `3.0.1` for `v3.0.1`.
pub fn plain_version(raw: &str) -> &str {
    let trimmed = raw.trim();
    trimmed.strip_prefix('v').unwrap_or(trimmed)
}

pub fn parse_version(raw: &str) -> Option<Version> {
    let plain = plain_version(raw);
    (plain.len() <= MAX_VERSION_BYTES)
        .then(|| Version::parse(plain).ok())
        .flatten()
}

/// Whether `offered` comes after `running`. A version that cannot be read is never newer.
pub fn is_newer(offered: &str, running: &str) -> bool {
    match (parse_version(offered), parse_version(running)) {
        // Build data after a `+` does not make a version newer.
        (Some(offered), Some(running)) => offered.cmp_precedence(&running).is_gt(),
        _ => false,
    }
}
