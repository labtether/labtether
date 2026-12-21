//! Pre-promotion seal verification (`cargo xtask verify-seal`).
//!
//! Enforces build-once promotion invariants with zero rebuilds:
//! - target branch must be `main`
//! - upstream `rc.yml` run must have concluded `success`
//! - candidate manifest schemaVersion, semver, immutable git SHA, PQ crypto
//!   invariants, artifact SHA-256s, and immutable Docker `@sha256:` digests all match.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use super::minisign::{decode_public_key, verify_file};
use super::seal::{
    CANDIDATE_MANIFEST_FILENAME, CandidateManifest, validate_git_sha, validate_sha256_hex,
    verify_candidate_dir,
};
use super::{AT_REST_CIPHER, PQ_TLS_KEY_EXCHANGE, take_flag_value};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifySealOptions {
    pub candidate_dir: PathBuf,
    pub manifest_path: PathBuf,
    pub expected_version: String,
    pub expected_git_sha: String,
    pub ref_name: String,
    pub rc_conclusion: String,
    pub expected_docker_digest: Option<String>,
    pub pubkey_path: Option<PathBuf>,
    pub signature_path: Option<PathBuf>,
    pub require_signed: bool,
}

pub fn validate_release_semver(version: &str) -> Result<(), String> {
    let rest = version
        .strip_prefix('v')
        .ok_or_else(|| format!("release version must start with 'v': {version}"))?;
    let (core, pre) = match rest.split_once('-') {
        Some((c, p)) => (c, Some(p)),
        None => (rest, None),
    };
    let parts: Vec<&str> = core.split('.').collect();
    if parts.len() != 3
        || parts
            .iter()
            .any(|p| p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit()))
    {
        return Err(format!("invalid release semver: {version}"));
    }
    if let Some(p) = pre
        && (p.is_empty()
            || !p
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-')))
    {
        return Err(format!("invalid prerelease tag in version: {version}"));
    }
    Ok(())
}

pub fn verify_seal(opts: &VerifySealOptions) -> Result<CandidateManifest, String> {
    if opts.ref_name != "main" && opts.ref_name != "refs/heads/main" {
        return Err(format!(
            "promote refused: source ref must be 'main', got '{}'",
            opts.ref_name
        ));
    }
    if opts.rc_conclusion != "success" {
        return Err(format!(
            "promote refused: upstream rc.yml run conclusion must be 'success', got '{}'",
            opts.rc_conclusion
        ));
    }
    validate_release_semver(&opts.expected_version)?;
    validate_git_sha(&opts.expected_git_sha)?;

    let manifest = verify_candidate_dir(&opts.candidate_dir, &opts.manifest_path)?;

    if manifest.version != opts.expected_version {
        return Err(format!(
            "manifest version mismatch: expected '{}', found '{}'",
            opts.expected_version, manifest.version
        ));
    }
    if !manifest
        .git_sha
        .eq_ignore_ascii_case(&opts.expected_git_sha)
    {
        return Err(format!(
            "manifest gitSha mismatch: expected '{}', found '{}'",
            opts.expected_git_sha, manifest.git_sha
        ));
    }
    if manifest.tls_key_exchange != PQ_TLS_KEY_EXCHANGE {
        return Err(format!(
            "manifest TLS key exchange must be {PQ_TLS_KEY_EXCHANGE}, found '{}'",
            manifest.tls_key_exchange
        ));
    }
    if manifest.at_rest_cipher != AT_REST_CIPHER {
        return Err(format!(
            "manifest at-rest cipher must be {AT_REST_CIPHER}, found '{}'",
            manifest.at_rest_cipher
        ));
    }
    if opts.require_signed && !manifest.signed {
        return Err("promote refused: candidate manifest is unsigned (signed=false)".to_owned());
    }

    verify_docker_digests(&manifest, opts.expected_docker_digest.as_deref())?;
    verify_sha256sums_if_present(&opts.candidate_dir, &manifest)?;

    if let Some(pubkey_path) = &opts.pubkey_path {
        let sig_path = opts
            .signature_path
            .clone()
            .unwrap_or_else(|| PathBuf::from(format!("{}.sig", opts.manifest_path.display())));
        let pub_text = fs::read_to_string(pubkey_path)
            .map_err(|e| format!("read pubkey {}: {e}", pubkey_path.display()))?;
        let pub_key = decode_public_key(&pub_text)?;
        verify_file(&pub_key, &opts.manifest_path, &sig_path)?;
    }
    Ok(manifest)
}

fn verify_docker_digests(
    manifest: &CandidateManifest,
    expected_digest: Option<&str>,
) -> Result<(), String> {
    if manifest.docker_images.is_empty() && expected_digest.is_some() {
        return Err("expected a sealed docker image digest, but manifest has none".to_owned());
    }
    for img in &manifest.docker_images {
        if img.repository.contains(':') && !img.repository.contains('/') {
            return Err(format!(
                "docker repository must not use a mutable tag: {}",
                img.repository
            ));
        }
        let hex = img
            .digest
            .strip_prefix("sha256:")
            .ok_or_else(|| format!("non-immutable docker digest: {}", img.digest))?;
        validate_sha256_hex(hex)?;
    }
    if let Some(want) = expected_digest {
        let hex = want
            .strip_prefix("sha256:")
            .ok_or_else(|| format!("expected docker digest must start with sha256:: {want}"))?;
        validate_sha256_hex(hex)?;
        if !manifest.docker_images.iter().any(|img| img.digest == want) {
            return Err(format!(
                "expected docker digest {want} not found in candidate manifest"
            ));
        }
    }
    Ok(())
}

fn verify_sha256sums_if_present(
    candidate_dir: &Path,
    manifest: &CandidateManifest,
) -> Result<(), String> {
    let sums_path = candidate_dir.join("SHA256SUMS");
    if !sums_path.is_file() {
        return Ok(());
    }
    let raw =
        fs::read_to_string(&sums_path).map_err(|e| format!("read {}: {e}", sums_path.display()))?;
    let mut from_sums = BTreeMap::new();
    for line in raw.lines().filter(|l| !l.trim().is_empty()) {
        let (hash, path) = line
            .split_once("  ")
            .ok_or_else(|| format!("malformed SHA256SUMS line: {line}"))?;
        validate_sha256_hex(hash)?;
        if from_sums.insert(path.to_owned(), hash.to_owned()).is_some() {
            return Err(format!("duplicate path in SHA256SUMS: {path}"));
        }
    }
    if from_sums.len() != manifest.artifacts.len() {
        return Err(format!(
            "SHA256SUMS entry count ({}) differs from manifest ({})",
            from_sums.len(),
            manifest.artifacts.len()
        ));
    }
    for art in &manifest.artifacts {
        match from_sums.get(&art.path) {
            Some(h) if h == &art.sha256 => {}
            Some(h) => {
                return Err(format!(
                    "SHA256SUMS mismatch for {}: sums={h}, manifest={}",
                    art.path, art.sha256
                ));
            }
            None => {
                return Err(format!("artifact missing from SHA256SUMS: {}", art.path));
            }
        }
    }
    Ok(())
}

pub fn cmd_verify_seal(args: &[String]) -> Result<(), String> {
    let (mut dir, mut manifest, mut version, mut git_sha) = (None, None, None, None);
    let mut ref_name = "main".to_owned();
    let mut rc_conclusion = "success".to_owned();
    let (mut expected_docker_digest, mut pubkey_path, mut signature_path) = (None, None, None);
    let mut require_signed = false;

    let mut idx = 0;
    while idx < args.len() {
        if args[idx] == "--require-signed" {
            require_signed = true;
            idx += 1;
            continue;
        }
        let (flag, val) = take_flag_value(args, &mut idx)?;
        match flag {
            "--candidate-dir" => dir = Some(PathBuf::from(val)),
            "--manifest" => manifest = Some(PathBuf::from(val)),
            "--version" => version = Some(val),
            "--git-sha" => git_sha = Some(val),
            "--ref" => ref_name = val,
            "--rc-conclusion" => rc_conclusion = val,
            "--docker-digest" => expected_docker_digest = Some(val),
            "--pubkey" => pubkey_path = Some(PathBuf::from(val)),
            "--sig" => signature_path = Some(PathBuf::from(val)),
            other => return Err(format!("unknown flag for verify-seal: {other}")),
        }
    }
    let candidate_dir = dir.ok_or("missing required flag --candidate-dir")?;
    let manifest_path = manifest.unwrap_or_else(|| candidate_dir.join(CANDIDATE_MANIFEST_FILENAME));

    let opts = VerifySealOptions {
        candidate_dir,
        manifest_path,
        expected_version: version.ok_or("missing required flag --version")?,
        expected_git_sha: git_sha.ok_or("missing required flag --git-sha")?,
        ref_name,
        rc_conclusion,
        expected_docker_digest,
        pubkey_path,
        signature_path,
        require_signed,
    };
    let verified = verify_seal(&opts)?;
    println!(
        "PASS  verify-seal {} ({}, {} artifact(s), {} image(s), {})",
        verified.version,
        verified.git_sha,
        verified.artifacts.len(),
        verified.docker_images.len(),
        verified.tls_key_exchange
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::release::seal::{SealOptions, parse_docker_image_spec, seal_candidate_dir};

    struct TempDir(PathBuf);
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// Risk: promoting from a feature branch, failed RC run, mismatched commit SHA,
    /// or non-immutable Docker digest would ship unverified or rebuilt release assets.
    #[test]
    fn verify_seal_enforces_main_success_sha_and_immutable_digest() {
        let dir = std::env::temp_dir().join(format!("lt-promote-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let _guard = TempDir(dir.clone());
        fs::write(dir.join("labtether-hub-rs-linux-amd64.tar.gz"), b"tarball").unwrap();

        let sha = "abcdef0123456789abcdef0123456789abcdef01";
        let digest = format!("sha256:{}", "c".repeat(64));
        let manifest_path = dir.join(CANDIDATE_MANIFEST_FILENAME);
        seal_candidate_dir(&SealOptions {
            artifacts_dir: dir.clone(),
            version: "v3.0.0".to_owned(),
            git_sha: sha.to_owned(),
            gpui_version: "0.3.0".to_owned(),
            out_path: manifest_path.clone(),
            signed: false,
            docker_images: vec![
                parse_docker_image_spec(&format!("ghcr.io/labtether/labtether@{digest}")).unwrap(),
            ],
            write_sha256sums: true,
        })
        .unwrap();

        let base = VerifySealOptions {
            candidate_dir: dir.clone(),
            manifest_path: manifest_path.clone(),
            expected_version: "v3.0.0".to_owned(),
            expected_git_sha: sha.to_owned(),
            ref_name: "main".to_owned(),
            rc_conclusion: "success".to_owned(),
            expected_docker_digest: Some(digest.clone()),
            pubkey_path: None,
            signature_path: None,
            require_signed: false,
        };
        assert!(verify_seal(&base).is_ok());

        let mut need_signed = base.clone();
        need_signed.require_signed = true;
        assert!(verify_seal(&need_signed).unwrap_err().contains("unsigned"));

        let mut bad_branch = base.clone();
        bad_branch.ref_name = "feat/demo".to_owned();
        assert!(verify_seal(&bad_branch).unwrap_err().contains("main"));

        let mut bad_rc = base.clone();
        bad_rc.rc_conclusion = "failure".to_owned();
        assert!(verify_seal(&bad_rc).unwrap_err().contains("success"));

        let mut bad_sha = base.clone();
        bad_sha.expected_git_sha = "1".repeat(40);
        assert!(verify_seal(&bad_sha).unwrap_err().contains("gitSha"));

        let mut bad_digest = base.clone();
        bad_digest.expected_docker_digest = Some(format!("sha256:{}", "d".repeat(64)));
        assert!(
            verify_seal(&bad_digest)
                .unwrap_err()
                .contains("docker digest")
        );
    }
}
