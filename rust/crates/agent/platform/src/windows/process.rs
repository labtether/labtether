//! Windows process and current-user helpers matching `platform::linux::process`.

use std::path::PathBuf;

/// Windows has no POSIX UID 0; return a non-zero placeholder.
pub fn current_euid() -> u32 {
    1000
}

/// Returns `(username, home_dir)` for the current Windows account.
pub fn current_user_account() -> (String, Option<PathBuf>) {
    let user = std::env::var("USERNAME")
        .map(|s| s.trim().to_owned())
        .unwrap_or_default();
    let home = std::env::var_os("USERPROFILE")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            let drive = std::env::var("HOMEDRIVE").ok()?;
            let path = std::env::var("HOMEPATH").ok()?;
            let joined = format!("{drive}{path}");
            (!joined.is_empty()).then(|| PathBuf::from(joined))
        });
    (user, home)
}
