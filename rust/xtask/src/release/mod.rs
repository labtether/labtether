//! Reproducible, post-quantum-verified release packager and manifest generator.

pub mod minisign;
pub mod pack_linux;
pub mod pack_macos;
pub mod pack_windows;
pub mod promote;
pub mod seal;
pub mod smoke_desktop;
pub mod visual_parity;

use std::collections::BTreeSet;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::gpui_version::parse_locked_versions;

const RELEASE_MANIFEST_SCHEMA_VERSION: u32 = 1;
const DEFAULT_RELEASE_BINARIES: &[&str] = &[
    "labtether-hub-rs",
    "labtether-agent-rs",
    "labtether-cli-rs",
    "labtether-desktop",
];
pub(crate) const PQ_TLS_KEY_EXCHANGE: &str = "X25519MLKEM768"; // gitleaks:allow
pub(crate) const AT_REST_CIPHER: &str = "AES-256-GCM";
const SHA256SUMS_FILENAME: &str = "SHA256SUMS.txt";
const MANIFEST_FILENAME: &str = "release-manifest.json";
const HASH_BUFFER_BYTES: usize = 64 * 1024;

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleasePackageOptions {
    pub version: String,
    pub target_triple: String,
    pub bin_dir: PathBuf,
    pub out_dir: PathBuf,
    pub binaries: Vec<String>,
    pub git_sha: Option<String>,
    pub dry_run: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtifactDigest {
    pub filename: String,
    pub sha256: String,
    pub bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseManifest {
    pub schema_version: u32,
    pub version: String,
    pub target_triple: String,
    pub git_sha: String,
    pub rustc_version: String,
    pub gpui_version: String,
    pub tls_key_exchange: String,
    pub at_rest_cipher: String,
    pub artifacts: Vec<ArtifactDigest>,
}

pub fn parse_release_args(args: &[String]) -> Result<ReleasePackageOptions, String> {
    let (mut version, mut target_triple, mut git_sha) = (None, None, None);
    let (mut bin_dir, mut out_dir) = (None, None);
    let (mut binaries, mut dry_run, mut idx) = (Vec::new(), false, 0);

    while idx < args.len() {
        if args[idx] == "--dry-run" {
            dry_run = true;
            idx += 1;
            continue;
        }
        let (flag, val) = take_flag_value(args, &mut idx)?;
        match flag {
            "--version" => version = Some(val),
            "--target" => target_triple = Some(val),
            "--bin-dir" => bin_dir = Some(PathBuf::from(val)),
            "--out-dir" => out_dir = Some(PathBuf::from(val)),
            "--binary" => binaries.push(val),
            "--git-sha" => git_sha = Some(val),
            other => return Err(format!("unknown flag: {other}")),
        }
    }

    if binaries.is_empty() {
        binaries = DEFAULT_RELEASE_BINARIES
            .iter()
            .map(|s| (*s).to_owned())
            .collect();
    }
    let opts = ReleasePackageOptions {
        version: version.ok_or("missing required flag --version")?,
        target_triple: target_triple.ok_or("missing required flag --target")?,
        bin_dir: bin_dir.ok_or("missing required flag --bin-dir")?,
        out_dir: out_dir.ok_or("missing required flag --out-dir")?,
        binaries,
        git_sha,
        dry_run,
    };
    validate_options(&opts)?;
    Ok(opts)
}

pub fn sha256_file(path: &Path) -> Result<(String, u64), String> {
    let mut file = File::open(path).map_err(|e| format!("open {}: {e}", path.display()))?;
    stream_hash_and_copy(&mut file, path, None)
}

pub fn format_sha256sums(digests: &[ArtifactDigest]) -> String {
    let mut sorted: Vec<&ArtifactDigest> = digests.iter().collect();
    sorted.sort_by(|a, b| a.filename.cmp(&b.filename).then(a.sha256.cmp(&b.sha256)));
    sorted
        .into_iter()
        .map(|d| format!("{}  {}\n", d.sha256, d.filename))
        .collect()
}

pub fn verify_lockfile_no_ring(lockfile_content: &str) -> Result<(), String> {
    let mut has_ring = false;
    let mut pkg_name: Option<&str> = None;
    let mut in_deps = false;
    let mut ring_dependents: Vec<String> = Vec::new();
    let mut webpki_has_aws_lc = false;

    for raw_line in lockfile_content.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line == "[[package]]" {
            pkg_name = None;
            in_deps = false;
            continue;
        }
        if in_deps {
            if line == "]" {
                in_deps = false;
            } else if let Some(dep) = parse_quoted_toml_string(line.trim_end_matches(',')) {
                let dep_name = dep.split_whitespace().next().unwrap_or("");
                if dep_name == "ring" {
                    ring_dependents.push(pkg_name.unwrap_or("<unknown>").to_owned());
                } else if pkg_name == Some("rustls-webpki") && dep_name == "aws-lc-rs" {
                    webpki_has_aws_lc = true;
                }
            }
            continue;
        }
        let Some((key, raw_val)) = line.split_once('=') else {
            continue;
        };
        match key.trim() {
            "name" => {
                pkg_name = parse_quoted_toml_string(raw_val);
                if pkg_name == Some("ring") {
                    has_ring = true;
                }
            }
            "dependencies" if raw_val.trim().starts_with('[') => {
                in_deps = !raw_val.contains(']');
            }
            _ => {}
        }
    }

    if !has_ring {
        return Ok(());
    }
    // rustls-webpki's `alloc` feature uses weak `ring?/alloc`, which Cargo records
    // in Cargo.lock even when `ring` is disabled and `aws-lc-rs` is active.
    if webpki_has_aws_lc
        && !ring_dependents.is_empty()
        && ring_dependents.iter().all(|d| d == "rustls-webpki")
    {
        return Ok(());
    }
    Err(
        "Cargo.lock contains forbidden active `ring` package; use `aws-lc-rs` for post-quantum TLS"
            .to_owned(),
    )
}

pub fn run_package_release(
    workspace_root: &Path,
    opts: &ReleasePackageOptions,
) -> Result<ReleaseManifest, String> {
    validate_options(opts)?;

    let lock_path = workspace_root.join("Cargo.lock");
    let lock_text =
        fs::read_to_string(&lock_path).map_err(|e| format!("read {}: {e}", lock_path.display()))?;
    verify_lockfile_no_ring(&lock_text)?;
    let gpui_version = extract_locked_gpui_version(&lock_text)?;

    let git_sha = match &opts.git_sha {
        Some(sha) => sha.clone(),
        None => {
            let sha = run_capture("git", &["rev-parse", "HEAD"], Some(workspace_root))?;
            validate_safe_token(&sha, "git-sha")?;
            sha
        }
    };
    let rustc_version = run_capture("rustc", &["--version"], None)?;

    let planned = resolve_planned_artifacts(opts)?;
    if !opts.dry_run {
        fs::create_dir_all(&opts.out_dir)
            .map_err(|e| format!("create {}: {e}", opts.out_dir.display()))?;
    }

    let mut artifacts = Vec::with_capacity(planned.len());
    for (src_path, filename) in planned {
        let (sha256, bytes) = if opts.dry_run {
            sha256_file(&src_path)?
        } else {
            copy_and_hash_atomic(&src_path, &opts.out_dir.join(&filename))?
        };
        artifacts.push(ArtifactDigest {
            filename,
            sha256,
            bytes,
        });
    }
    artifacts.sort_by(|a, b| a.filename.cmp(&b.filename));

    let manifest = ReleaseManifest {
        schema_version: RELEASE_MANIFEST_SCHEMA_VERSION,
        version: opts.version.clone(),
        target_triple: opts.target_triple.clone(),
        git_sha,
        rustc_version,
        gpui_version,
        tls_key_exchange: PQ_TLS_KEY_EXCHANGE.to_owned(),
        at_rest_cipher: AT_REST_CIPHER.to_owned(),
        artifacts,
    };

    if !opts.dry_run {
        let sums = format_sha256sums(&manifest.artifacts);
        atomic_write_bytes(&opts.out_dir.join(SHA256SUMS_FILENAME), sums.as_bytes())?;
        let mut json = serde_json::to_string_pretty(&manifest)
            .map_err(|e| format!("serialize manifest: {e}"))?;
        json.push('\n');
        atomic_write_bytes(&opts.out_dir.join(MANIFEST_FILENAME), json.as_bytes())?;
    }
    Ok(manifest)
}

pub(crate) fn take_flag_value<'a>(
    args: &'a [String],
    idx: &mut usize,
) -> Result<(&'a str, String), String> {
    let raw = args[*idx].as_str();
    if let Some((flag, value)) = raw.split_once('=') {
        if !flag.starts_with("--") {
            return Err(format!("unknown flag: {raw}"));
        }
        *idx += 1;
        return Ok((flag, value.to_owned()));
    }
    let val = args
        .get(*idx + 1)
        .ok_or_else(|| format!("missing value for {raw}"))?
        .clone();
    *idx += 2;
    Ok((raw, val))
}

fn validate_options(opts: &ReleasePackageOptions) -> Result<(), String> {
    validate_safe_token(&opts.version, "version")?;
    validate_safe_token(&opts.target_triple, "target")?;
    for (dir, flag) in [(&opts.bin_dir, "--bin-dir"), (&opts.out_dir, "--out-dir")] {
        if dir.as_os_str().is_empty() {
            return Err(format!("empty value for {flag}"));
        }
    }
    if let Some(sha) = &opts.git_sha {
        validate_safe_token(sha, "git-sha")?;
    }
    if opts.binaries.is_empty() {
        return Err("at least one binary name is required".to_owned());
    }
    for name in &opts.binaries {
        validate_safe_token(name, "binary")?;
    }
    Ok(())
}

pub(crate) fn validate_safe_token(value: &str, label: &str) -> Result<(), String> {
    let safe = value
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'));
    if value.is_empty() || !safe || value.starts_with('.') || value.contains("..") {
        return Err(format!("invalid {label}: {value}"));
    }
    Ok(())
}

fn resolve_planned_artifacts(
    opts: &ReleasePackageOptions,
) -> Result<Vec<(PathBuf, String)>, String> {
    let is_windows = opts.target_triple.contains("windows");
    let mut seen = BTreeSet::new();
    let mut planned = Vec::with_capacity(opts.binaries.len());
    for raw_name in &opts.binaries {
        let src_name = if is_windows && !raw_name.ends_with(".exe") {
            format!("{raw_name}.exe")
        } else {
            raw_name.clone()
        };
        let staged_name = match src_name.strip_suffix(".exe") {
            Some(stem) => format!("{stem}-{}-{}.exe", opts.version, opts.target_triple),
            None => format!("{src_name}-{}-{}", opts.version, opts.target_triple),
        };
        if !seen.insert(staged_name.clone()) {
            return Err(format!("duplicate binary artifact: {staged_name}"));
        }
        let src_path = opts.bin_dir.join(&src_name);
        if !src_path.is_file() {
            return Err(format!("missing binary artifact: {}", src_path.display()));
        }
        planned.push((src_path, staged_name));
    }
    Ok(planned)
}

pub(crate) fn extract_locked_gpui_version(lockfile_content: &str) -> Result<String, String> {
    let locked = parse_locked_versions(lockfile_content);
    match locked.get("gpui").map(Vec::as_slice) {
        Some([version]) => Ok(version.clone()),
        Some(versions) => Err(format!(
            "multiple versions of gpui found in Cargo.lock ({})",
            versions.join(", ")
        )),
        None => Err("gpui not found in Cargo.lock".to_owned()),
    }
}

fn run_capture(program: &str, args: &[&str], cwd: Option<&Path>) -> Result<String, String> {
    let mut cmd = Command::new(program);
    cmd.args(args);
    if let Some(dir) = cwd {
        cmd.current_dir(dir);
    }
    let out = cmd
        .output()
        .map_err(|e| format!("failed to run {program} {}: {e}", args.join(" ")))?;
    if !out.status.success() {
        return Err(format!(
            "{program} {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    let text = String::from_utf8(out.stdout)
        .map_err(|e| format!("non-utf8 {program} output: {e}"))?
        .trim()
        .to_owned();
    if text.is_empty() {
        return Err(format!(
            "{program} {} returned empty output",
            args.join(" ")
        ));
    }
    Ok(text)
}

fn parse_quoted_toml_string(raw: &str) -> Option<&str> {
    let inner = raw.trim().strip_prefix('"')?;
    inner.find('"').map(|end| &inner[..end])
}

fn encode_hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

fn stream_hash_and_copy(
    reader: &mut File,
    src: &Path,
    mut sink: Option<(&mut File, &Path)>,
) -> Result<(String, u64), String> {
    let mut hasher = Sha256::new();
    let mut buf = [0u8; HASH_BUFFER_BYTES];
    let mut total = 0u64;
    loop {
        let read = match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(format!("read {}: {err}", src.display())),
        };
        if let Some((out, dst)) = sink.as_mut() {
            out.write_all(&buf[..read])
                .map_err(|e| format!("write {}: {e}", dst.display()))?;
        }
        hasher.update(&buf[..read]);
        total += read as u64;
    }
    Ok((encode_hex_lower(&hasher.finalize()), total))
}

fn copy_and_hash_atomic(src: &Path, dst: &Path) -> Result<(String, u64), String> {
    let mut reader = File::open(src).map_err(|e| format!("open {}: {e}", src.display()))?;
    let perms = reader
        .metadata()
        .map_err(|e| format!("stat {}: {e}", src.display()))?
        .permissions();
    write_temp_atomic(dst, |writer, tmp| {
        let digest = stream_hash_and_copy(&mut reader, src, Some((&mut *writer, tmp)))?;
        writer
            .set_permissions(perms)
            .map_err(|e| format!("chmod {}: {e}", tmp.display()))?;
        Ok(digest)
    })
}

pub(crate) fn atomic_write_bytes(dst: &Path, data: &[u8]) -> Result<(), String> {
    write_temp_atomic(dst, |writer, tmp| {
        writer
            .write_all(data)
            .map_err(|e| format!("write {}: {e}", tmp.display()))
    })
}

fn write_temp_atomic<T>(
    dst: &Path,
    write_fn: impl FnOnce(&mut File, &Path) -> Result<T, String>,
) -> Result<T, String> {
    let parent = dst
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let name = dst
        .file_name()
        .map(|n| n.to_string_lossy())
        .ok_or_else(|| format!("destination has no filename: {}", dst.display()))?;
    let seq = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp = parent.join(format!(".{name}.{}.{seq}.tmp", std::process::id()));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp)
        .map_err(|e| format!("create {}: {e}", tmp.display()))?;
    let res = write_fn(&mut file, &tmp).and_then(|val| {
        file.sync_all()
            .map(|()| val)
            .map_err(|e| format!("sync {}: {e}", tmp.display()))
    });
    drop(file);
    let res = res.and_then(|val| {
        fs::rename(&tmp, dst)
            .map(|()| val)
            .map_err(|e| format!("rename {} -> {}: {e}", tmp.display(), dst.display()))
    });
    if res.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    res
}

#[cfg(test)]
mod tests;
