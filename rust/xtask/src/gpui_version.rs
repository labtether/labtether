//! Verifies `gpui` and `gpui_platform` in `rust/Cargo.lock` match the latest stable crates.io release.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::process::Command;

use serde::Deserialize;

const GPUI_CRATES: &[&str] = &["gpui", "gpui_platform"];

#[derive(Debug, Deserialize)]
struct CratesIoResponse {
    #[serde(rename = "crate")]
    krate: CrateDetails,
}

#[derive(Debug, Deserialize)]
struct CrateDetails {
    max_stable_version: Option<String>,
}

pub fn check_latest_gpui(rust_root: &Path) -> Result<(), String> {
    let lock_path = rust_root.join("Cargo.lock");
    let lock_text =
        fs::read_to_string(&lock_path).map_err(|e| format!("read {}: {e}", lock_path.display()))?;

    for &crate_name in GPUI_CRATES {
        let latest = fetch_crates_io_max_stable(crate_name)?;
        let locked = verify_locked_matches_latest(&lock_text, crate_name, &latest)?;
        println!("{crate_name} {locked} matches latest stable on crates.io");
    }
    Ok(())
}

fn fetch_crates_io_max_stable(crate_name: &str) -> Result<String, String> {
    let url = format!("https://crates.io/api/v1/crates/{crate_name}");
    let out = Command::new("curl")
        .args([
            "--fail",
            "--location",
            "--silent",
            "--show-error",
            "--retry",
            "3",
            "--max-time",
            "20",
            "-H",
            "User-Agent: labtether-xtask (https://github.com/labtether/labtether)",
            &url,
        ])
        .output()
        .map_err(|e| format!("failed to run curl for {crate_name}: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "crates.io query for {crate_name} failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    let body = String::from_utf8(out.stdout)
        .map_err(|e| format!("non-utf8 crates.io response for {crate_name}: {e}"))?;
    parse_crates_io_max_stable(&body, crate_name)
}

pub fn parse_crates_io_max_stable(body: &str, crate_name: &str) -> Result<String, String> {
    let parsed: CratesIoResponse = serde_json::from_str(body)
        .map_err(|e| format!("parse crates.io metadata for {crate_name}: {e}"))?;
    let version = parsed
        .krate
        .max_stable_version
        .map(|v| v.trim().to_owned())
        .filter(|v| !v.is_empty())
        .ok_or_else(|| format!("crates.io response for {crate_name} has no max_stable_version"))?;
    Ok(version)
}

pub fn parse_locked_versions(lockfile: &str) -> BTreeMap<String, Vec<String>> {
    let mut versions: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut in_package = false;
    let mut current_name: Option<String> = None;
    let mut current_version: Option<String> = None;

    let flush = |versions: &mut BTreeMap<String, Vec<String>>,
                 name: &mut Option<String>,
                 version: &mut Option<String>| {
        if let (Some(n), Some(v)) = (name.take(), version.take()) {
            versions.entry(n).or_default().push(v);
        }
    };

    for raw_line in lockfile.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line == "[[package]]" {
            flush(&mut versions, &mut current_name, &mut current_version);
            in_package = true;
            continue;
        }
        if line.starts_with('[') {
            flush(&mut versions, &mut current_name, &mut current_version);
            in_package = false;
            continue;
        }
        if !in_package {
            continue;
        }
        if let Some((key, raw_val)) = line.split_once('=') {
            let key = key.trim();
            if let Some(val) = parse_quoted_toml_string(raw_val) {
                match key {
                    "name" => current_name = Some(val.to_owned()),
                    "version" => current_version = Some(val.to_owned()),
                    _ => {}
                }
            }
        }
    }
    flush(&mut versions, &mut current_name, &mut current_version);
    versions
}

fn parse_quoted_toml_string(raw: &str) -> Option<&str> {
    let trimmed = raw.trim();
    let inner = trimmed.strip_prefix('"')?;
    let end = inner.find('"')?;
    Some(&inner[..end])
}

pub fn verify_locked_matches_latest(
    lockfile: &str,
    crate_name: &str,
    latest_stable: &str,
) -> Result<String, String> {
    let locked_map = parse_locked_versions(lockfile);
    let Some(versions) = locked_map.get(crate_name) else {
        return Err(format!("{crate_name} not found in rust/Cargo.lock"));
    };
    if versions.len() > 1 {
        return Err(format!(
            "multiple versions of {crate_name} found in rust/Cargo.lock ({}); unify on latest stable {latest_stable}",
            versions.join(", ")
        ));
    }
    let locked = &versions[0];
    if locked != latest_stable {
        return Err(format!(
            "{crate_name} in rust/Cargo.lock is {locked}, but latest stable on crates.io is {latest_stable}; update rust/Cargo.toml and run `cargo update -p {crate_name}`"
        ));
    }
    Ok(locked.clone())
}

#[cfg(test)]
mod tests {
    use super::{parse_crates_io_max_stable, parse_locked_versions, verify_locked_matches_latest};

    const SAMPLE_LOCK: &str = r#"
# This file is automatically @generated by Cargo.
version = 4

[[package]]
name = "gpui"
version = "0.3.0"
source = "registry+https://github.com/rust-lang/crates.io-index"

[[package]]
name = "gpui_platform"
version = "0.3.0"
source = "registry+https://github.com/rust-lang/crates.io-index"
"#;

    /// Risk: stale, missing, or duplicated `gpui` / `gpui_platform` pins in `Cargo.lock`
    /// silently drift behind the latest stable release.
    #[test]
    fn parses_lockfile_and_detects_gpui_version_mismatches() {
        let versions = parse_locked_versions(SAMPLE_LOCK);
        assert_eq!(versions.get("gpui"), Some(&vec!["0.3.0".to_owned()]));
        assert_eq!(
            versions.get("gpui_platform"),
            Some(&vec!["0.3.0".to_owned()])
        );

        assert_eq!(
            verify_locked_matches_latest(SAMPLE_LOCK, "gpui", "0.3.0").unwrap(),
            "0.3.0"
        );

        let stale = verify_locked_matches_latest(SAMPLE_LOCK, "gpui", "0.4.0").unwrap_err();
        assert!(stale.contains("0.3.0"), "{stale}");
        assert!(stale.contains("0.4.0"), "{stale}");
        assert!(stale.contains("cargo update -p gpui"), "{stale}");

        let missing =
            verify_locked_matches_latest(SAMPLE_LOCK, "gpui_missing", "0.3.0").unwrap_err();
        assert!(missing.contains("not found"), "{missing}");

        let duplicate_lock =
            format!("{SAMPLE_LOCK}\n[[package]]\nname = \"gpui\"\nversion = \"0.2.2\"\n");
        let dup_err = verify_locked_matches_latest(&duplicate_lock, "gpui", "0.3.0").unwrap_err();
        assert!(dup_err.contains("multiple versions"), "{dup_err}");
    }

    /// Risk: crates.io schema changes or empty stable versions pass silently instead of failing closed.
    #[test]
    fn parses_crates_io_max_stable_version_or_fails_closed() {
        let ok = parse_crates_io_max_stable(
            r#"{"crate":{"id":"gpui","max_stable_version":"0.3.0"}}"#,
            "gpui",
        )
        .unwrap();
        assert_eq!(ok, "0.3.0");

        let null_err = parse_crates_io_max_stable(
            r#"{"crate":{"id":"gpui","max_stable_version":null}}"#,
            "gpui",
        )
        .unwrap_err();
        assert!(null_err.contains("max_stable_version"), "{null_err}");
    }
}
