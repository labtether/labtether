//! Candidate artifact manifest sealing and verification (`candidate-manifest.json`).
//!
//! Walks a candidate directory without following symlinks, rejects any symlink
//! or untracked path, and records deterministic SHA-256 digests and sizes.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use super::{
    AT_REST_CIPHER, PQ_TLS_KEY_EXCHANGE, atomic_write_bytes, sha256_file, take_flag_value,
    validate_safe_token,
};

pub const CANDIDATE_MANIFEST_SCHEMA_VERSION: u32 = 1;
pub const CANDIDATE_MANIFEST_FILENAME: &str = "candidate-manifest.json";
const CANDIDATE_MANIFEST_SIG_FILENAME: &str = "candidate-manifest.json.sig";
const CANDIDATE_SHA256SUMS_FILENAME: &str = "SHA256SUMS";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SealedArtifact {
    pub path: String,
    pub sha256: String,
    pub bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DockerImageDigest {
    pub repository: String,
    pub digest: String,
    pub platforms: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CandidateManifest {
    pub schema_version: u32,
    pub version: String,
    pub git_sha: String,
    pub built_at_unix: u64,
    pub gpui_version: String,
    pub tls_key_exchange: String,
    pub at_rest_cipher: String,
    #[serde(default)]
    pub signed: bool,
    #[serde(default)]
    pub docker_images: Vec<DockerImageDigest>,
    pub artifacts: Vec<SealedArtifact>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SealOptions {
    pub artifacts_dir: PathBuf,
    pub version: String,
    pub git_sha: String,
    pub gpui_version: String,
    pub out_path: PathBuf,
    pub signed: bool,
    pub docker_images: Vec<DockerImageDigest>,
    pub write_sha256sums: bool,
}

pub fn validate_git_sha(sha: &str) -> Result<(), String> {
    let valid = sha.len() == 40 && sha.bytes().all(|b| b.is_ascii_hexdigit());
    if !valid {
        return Err(format!("invalid 40-char git SHA: {sha}"));
    }
    Ok(())
}

pub fn validate_sha256_hex(hex: &str) -> Result<(), String> {
    let valid = hex.len() == 64
        && hex
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
    if !valid {
        return Err(format!("invalid lowercase SHA-256 hex digest: {hex}"));
    }
    Ok(())
}

pub fn parse_docker_image_spec(raw: &str) -> Result<DockerImageDigest, String> {
    let (repo_part, rest) = raw
        .split_once('@')
        .ok_or_else(|| format!("docker image must use immutable @sha256: digest: {raw}"))?;
    let (digest, platforms) = match rest.split_once('=') {
        Some((d, plats)) => (
            d.trim(),
            plats
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect(),
        ),
        None => (
            rest.trim(),
            vec!["linux/amd64".to_owned(), "linux/arm64".to_owned()],
        ),
    };
    let repo = repo_part.trim();
    if repo.is_empty() || repo.contains(':') && !repo.contains('/') {
        return Err(format!("invalid docker image repository: {repo}"));
    }
    let hex = digest
        .strip_prefix("sha256:")
        .ok_or_else(|| format!("docker image digest must start with sha256:: {digest}"))?;
    validate_sha256_hex(hex)?;
    if platforms.is_empty() {
        return Err(format!("docker image must declare platforms: {raw}"));
    }
    Ok(DockerImageDigest {
        repository: repo.to_owned(),
        digest: digest.to_owned(),
        platforms,
    })
}

pub fn validate_rel_path(rel: &str) -> Result<(), String> {
    if rel.is_empty() || rel.starts_with('/') || rel.contains('\\') {
        return Err(format!("invalid relative artifact path: {rel}"));
    }
    for segment in rel.split('/') {
        if segment.is_empty() || segment == "." || segment == ".." {
            return Err(format!("unsafe path segment in artifact path: {rel}"));
        }
    }
    Ok(())
}

pub fn collect_regular_files(root: &Path) -> Result<Vec<(String, PathBuf)>, String> {
    let root_meta =
        fs::symlink_metadata(root).map_err(|e| format!("stat {}: {e}", root.display()))?;
    if root_meta.file_type().is_symlink() {
        return Err(format!(
            "candidate root must not be a symlink: {}",
            root.display()
        ));
    }
    if !root_meta.is_dir() {
        return Err(format!(
            "candidate root is not a directory: {}",
            root.display()
        ));
    }
    let mut found = Vec::new();
    walk_checked(root, Path::new(""), &mut found)?;
    found.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(found)
}

fn walk_checked(root: &Path, rel: &Path, out: &mut Vec<(String, PathBuf)>) -> Result<(), String> {
    let dir = if rel.as_os_str().is_empty() {
        root.to_path_buf()
    } else {
        root.join(rel)
    };
    let mut entries: Vec<fs::DirEntry> = fs::read_dir(&dir)
        .map_err(|e| format!("read dir {}: {e}", dir.display()))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| format!("read dir entry in {}: {e}", dir.display()))?;
    entries.sort_by_key(|e| e.file_name());

    for entry in entries {
        let name = entry
            .file_name()
            .into_string()
            .map_err(|_| format!("non-UTF-8 filename under {}", dir.display()))?;
        if name.starts_with('.') {
            return Err(format!("hidden/untracked file rejected: {name}"));
        }
        let child_rel = if rel.as_os_str().is_empty() {
            PathBuf::from(&name)
        } else {
            rel.join(&name)
        };
        let full = root.join(&child_rel);
        let meta =
            fs::symlink_metadata(&full).map_err(|e| format!("lstat {}: {e}", full.display()))?;
        let ft = meta.file_type();
        if ft.is_symlink() {
            return Err(format!(
                "symlink rejected in candidate tree: {}",
                child_rel.display()
            ));
        }
        if ft.is_dir() {
            walk_checked(root, &child_rel, out)?;
        } else if ft.is_file() {
            let rel_posix = child_rel.to_string_lossy().replace('\\', "/");
            validate_rel_path(&rel_posix)?;
            out.push((rel_posix, full));
        } else {
            return Err(format!(
                "unsupported non-regular file rejected: {}",
                child_rel.display()
            ));
        }
    }
    Ok(())
}

fn is_control_file(rel: &str) -> bool {
    matches!(
        rel,
        CANDIDATE_MANIFEST_FILENAME
            | CANDIDATE_MANIFEST_SIG_FILENAME
            | CANDIDATE_SHA256SUMS_FILENAME
    )
}

pub fn seal_candidate_dir(opts: &SealOptions) -> Result<CandidateManifest, String> {
    validate_safe_token(&opts.version, "version")?;
    validate_git_sha(&opts.git_sha)?;
    validate_safe_token(&opts.gpui_version, "gpui-version")?;
    for img in &opts.docker_images {
        let hex = img
            .digest
            .strip_prefix("sha256:")
            .ok_or_else(|| format!("docker digest missing sha256: prefix: {}", img.digest))?;
        validate_sha256_hex(hex)?;
    }

    let files = collect_regular_files(&opts.artifacts_dir)?;
    let mut artifacts = Vec::new();
    for (rel, full) in files {
        if is_control_file(&rel) {
            continue;
        }
        let (sha256, bytes) = sha256_file(&full)?;
        artifacts.push(SealedArtifact {
            path: rel,
            sha256,
            bytes,
        });
    }
    if artifacts.is_empty() {
        return Err(format!(
            "no release artifacts found in {}",
            opts.artifacts_dir.display()
        ));
    }

    let built_at_unix = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let manifest = CandidateManifest {
        schema_version: CANDIDATE_MANIFEST_SCHEMA_VERSION,
        version: opts.version.clone(),
        git_sha: opts.git_sha.to_ascii_lowercase(),
        built_at_unix,
        gpui_version: opts.gpui_version.clone(),
        tls_key_exchange: PQ_TLS_KEY_EXCHANGE.to_owned(),
        at_rest_cipher: AT_REST_CIPHER.to_owned(),
        signed: opts.signed,
        docker_images: opts.docker_images.clone(),
        artifacts,
    };

    if let Some(parent) = opts.out_path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|e| format!("create {}: {e}", parent.display()))?;
    }
    let mut json =
        serde_json::to_string_pretty(&manifest).map_err(|e| format!("serialize manifest: {e}"))?;
    json.push('\n');
    atomic_write_bytes(&opts.out_path, json.as_bytes())?;

    if opts.write_sha256sums {
        let sums: String = manifest
            .artifacts
            .iter()
            .map(|a| format!("{}  {}\n", a.sha256, a.path))
            .collect();
        let sums_path = opts
            .out_path
            .parent()
            .unwrap_or(Path::new("."))
            .join(CANDIDATE_SHA256SUMS_FILENAME);
        atomic_write_bytes(&sums_path, sums.as_bytes())?;
    }
    Ok(manifest)
}

pub fn verify_candidate_dir(
    artifacts_dir: &Path,
    manifest_path: &Path,
) -> Result<CandidateManifest, String> {
    let raw = fs::read_to_string(manifest_path)
        .map_err(|e| format!("read {}: {e}", manifest_path.display()))?;
    let manifest: CandidateManifest = serde_json::from_str(&raw)
        .map_err(|e| format!("parse {}: {e}", manifest_path.display()))?;
    if manifest.schema_version != CANDIDATE_MANIFEST_SCHEMA_VERSION {
        return Err(format!(
            "unsupported candidate manifest schemaVersion {} (expected {CANDIDATE_MANIFEST_SCHEMA_VERSION})",
            manifest.schema_version
        ));
    }
    validate_safe_token(&manifest.version, "version")?;
    validate_git_sha(&manifest.git_sha)?;

    let mut expected = BTreeMap::new();
    for item in &manifest.artifacts {
        validate_rel_path(&item.path)?;
        validate_sha256_hex(&item.sha256)?;
        if expected.insert(item.path.clone(), item).is_some() {
            return Err(format!("duplicate artifact in manifest: {}", item.path));
        }
    }
    if expected.is_empty() {
        return Err("candidate manifest lists zero artifacts".to_owned());
    }

    let on_disk = collect_regular_files(artifacts_dir)?;
    let mut seen = BTreeSet::new();
    for (rel, full) in on_disk {
        if is_control_file(&rel) {
            continue;
        }
        let Some(entry) = expected.get(&rel) else {
            return Err(format!("untracked file in candidate directory: {rel}"));
        };
        let (actual_sha, actual_bytes) = sha256_file(&full)?;
        if actual_bytes != entry.bytes {
            return Err(format!(
                "size mismatch for {rel}: expected {}, got {actual_bytes}",
                entry.bytes
            ));
        }
        if actual_sha != entry.sha256 {
            return Err(format!(
                "SHA-256 mismatch for {rel}: expected {}, got {actual_sha}",
                entry.sha256
            ));
        }
        seen.insert(rel);
    }

    let missing: Vec<&str> = expected
        .keys()
        .filter(|k| !seen.contains(k.as_str()))
        .map(String::as_str)
        .collect();
    if !missing.is_empty() {
        return Err(format!(
            "missing sealed artifact(s): {}",
            missing.join(", ")
        ));
    }
    Ok(manifest)
}

pub fn cmd_seal_candidate(workspace_root: &Path, args: &[String]) -> Result<(), String> {
    let (mut dir, mut version, mut git_sha, mut out_path) = (None, None, None, None);
    let (mut docker_images, mut verify_only, mut write_sums, mut signed) =
        (Vec::new(), false, true, false);
    let mut idx = 0;
    while idx < args.len() {
        match args[idx].as_str() {
            "--verify-only" => {
                verify_only = true;
                idx += 1;
            }
            "--no-sha256sums" => {
                write_sums = false;
                idx += 1;
            }
            _ => {
                let (flag, val) = take_flag_value(args, &mut idx)?;
                match flag {
                    "--artifacts-dir" => dir = Some(PathBuf::from(val)),
                    "--version" => version = Some(val),
                    "--git-sha" => git_sha = Some(val),
                    "--out" => out_path = Some(PathBuf::from(val)),
                    "--signed" => signed = val == "true",
                    "--docker-image" => docker_images.push(parse_docker_image_spec(&val)?),
                    other => return Err(format!("unknown flag for seal-candidate: {other}")),
                }
            }
        }
    }

    let artifacts_dir = dir.ok_or("missing required flag --artifacts-dir")?;
    let manifest_path = out_path.unwrap_or_else(|| artifacts_dir.join(CANDIDATE_MANIFEST_FILENAME));

    if verify_only {
        let verified = verify_candidate_dir(&artifacts_dir, &manifest_path)?;
        println!(
            "PASS  verified {} artifact(s) for {} ({})",
            verified.artifacts.len(),
            verified.version,
            verified.git_sha
        );
        return Ok(());
    }

    let lock_text = fs::read_to_string(workspace_root.join("Cargo.lock"))
        .map_err(|e| format!("read Cargo.lock: {e}"))?;
    super::verify_lockfile_no_ring(&lock_text)?;
    let gpui_version = super::extract_locked_gpui_version(&lock_text)?;

    let opts = SealOptions {
        artifacts_dir,
        version: version.ok_or("missing required flag --version")?,
        git_sha: git_sha.ok_or("missing required flag --git-sha")?,
        gpui_version,
        out_path: manifest_path.clone(),
        signed,
        docker_images,
        write_sha256sums: write_sums,
    };
    let manifest = seal_candidate_dir(&opts)?;
    println!(
        "PASS  sealed {} artifact(s) -> {} (schemaVersion {})",
        manifest.artifacts.len(),
        manifest_path.display(),
        manifest.schema_version
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDir(PathBuf);
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn temp_root(tag: &str) -> TempDir {
        let p = std::env::temp_dir().join(format!("lt-seal-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).expect("create temp dir");
        TempDir(p)
    }

    /// Risk: tampered artifacts, untracked files, or symlinks in a release candidate
    /// could slip past promotion and ship unverified payloads.
    #[test]
    fn seals_verifies_and_rejects_tamper_untracked_and_symlinks() {
        let root = temp_root("roundtrip");
        let sub = root.0.join("linux-amd64");
        fs::create_dir_all(&sub).unwrap();
        let bin = sub.join("labtether-hub-rs");
        fs::write(&bin, b"hub-binary-payload").unwrap();

        let digest_spec = format!("ghcr.io/labtether/labtether@sha256:{}", "a".repeat(64));
        let manifest_path = root.0.join(CANDIDATE_MANIFEST_FILENAME);
        let manifest = seal_candidate_dir(&SealOptions {
            artifacts_dir: root.0.clone(),
            version: "v3.0.0-rc.1".to_owned(),
            git_sha: "0123456789abcdef0123456789abcdef01234567".to_owned(),
            gpui_version: "0.3.0".to_owned(),
            out_path: manifest_path.clone(),
            signed: false,
            docker_images: vec![parse_docker_image_spec(&digest_spec).unwrap()],
            write_sha256sums: true,
        })
        .expect("seal succeeds");
        assert_eq!(manifest.schema_version, 1);
        assert_eq!(manifest.artifacts.len(), 1);
        assert_eq!(manifest.artifacts[0].path, "linux-amd64/labtether-hub-rs");
        let raw_json = fs::read_to_string(&manifest_path).unwrap();
        assert!(raw_json.contains("\"schemaVersion\": 1"));

        let verified = verify_candidate_dir(&root.0, &manifest_path).expect("verify ok");
        assert_eq!(verified, manifest);

        // Untracked file must fail verification.
        let extra = root.0.join("extra.bin");
        fs::write(&extra, b"sneaky").unwrap();
        assert!(
            verify_candidate_dir(&root.0, &manifest_path)
                .unwrap_err()
                .contains("untracked")
        );
        fs::remove_file(&extra).unwrap();

        // Tampered content must fail verification.
        fs::write(&bin, b"hub-binary-tamperd").unwrap();
        assert!(
            verify_candidate_dir(&root.0, &manifest_path)
                .unwrap_err()
                .contains("SHA-256 mismatch")
        );
        fs::write(&bin, b"hub-binary-payload").unwrap();

        #[cfg(unix)]
        {
            let link = root.0.join("link.bin");
            std::os::unix::fs::symlink(&bin, &link).unwrap();
            assert!(
                verify_candidate_dir(&root.0, &manifest_path)
                    .unwrap_err()
                    .contains("symlink")
            );
            fs::remove_file(&link).unwrap();
        }
    }
}
