//! Unit tests for `release`.

use super::*;

const CLEAN_LOCK: &str = "version = 4\n\n[[package]]\nname = \"gpui\"\nversion = \"0.3.0\"\n\n[[package]]\nname = \"keyring\"\nversion = \"3.0.0\"\n";

struct TempDir(PathBuf);
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn owned(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| (*s).to_owned()).collect()
}

fn base_args(extra: &[&str]) -> Vec<String> {
    let mut args = owned(&["--target", "x86_64-unknown-linux-gnu"]);
    args.extend(owned(&["--bin-dir", "/tmp/bin", "--out-dir", "/tmp/out"]));
    args.extend(owned(extra));
    args
}

/// Risk: invalid release flags or path-traversal values write artifacts outside `out_dir`.
#[test]
fn parses_release_args_defaults_and_rejects_traversal() {
    let defaults =
        parse_release_args(&base_args(&["--version", "3.0.0-rc.1"])).expect("defaults parse");
    assert_eq!(defaults.binaries, DEFAULT_RELEASE_BINARIES);
    assert!(!defaults.dry_run && defaults.git_sha.is_none());

    let mut custom_args = base_args(&["--version=3.0.0", "--git-sha", "0123456789abcdef"]);
    custom_args.extend(owned(&["--binary", "labtether-cli-rs"]));
    custom_args.extend(owned(&["--binary=labtether-agent-rs", "--dry-run"]));
    let custom = parse_release_args(&custom_args).expect("custom args parse");
    assert_eq!(custom.binaries, ["labtether-cli-rs", "labtether-agent-rs"]);
    assert_eq!(custom.git_sha.as_deref(), Some("0123456789abcdef"));
    assert!(custom.dry_run);

    for bad_ver in ["../1.0.0", "1.0.0/evil", ".hidden", ""] {
        assert!(parse_release_args(&base_args(&["--version", bad_ver])).is_err());
    }
    for bad_bin in ["../evil", "dir/bin", "dir\\bin", ""] {
        let args = base_args(&["--version", "3.0.0", "--binary", bad_bin]);
        assert!(parse_release_args(&args).is_err());
    }
}

/// Risk: a transitive `ring` dependency slips into a release build instead of `aws-lc-rs`.
#[test]
fn verify_lockfile_no_ring_allows_clean_and_blocks_ring() {
    assert!(verify_lockfile_no_ring(CLEAN_LOCK).is_ok());
    assert!(verify_lockfile_no_ring("# name = \"ring\"\n").is_ok());
    let with_ring = format!("{CLEAN_LOCK}\n[[package]]\nname = \"ring\"\nversion = \"0.17.14\"\n");
    let err = verify_lockfile_no_ring(&with_ring).unwrap_err();
    assert!(err.contains("ring") && err.contains("aws-lc-rs"), "{err}");
}

/// Risk: non-deterministic checksum order or corrupt manifest metadata breaks release verification.
#[test]
fn stages_release_artifacts_sums_and_pq_manifest() {
    let root = std::env::temp_dir().join(format!("labtether-release-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let (ws, bin_dir, out_dir) = (root.join("rust"), root.join("bin"), root.join("out"));
    let _dir = TempDir(root);
    fs::create_dir_all(&ws).expect("create ws");
    fs::create_dir_all(&bin_dir).expect("create bin");
    fs::write(ws.join("Cargo.lock"), CLEAN_LOCK).expect("write lock");
    fs::write(bin_dir.join("labtether-hub-rs.exe"), b"hub-bytes").expect("write hub");
    fs::write(bin_dir.join("labtether-cli-rs.exe"), b"cli").expect("write cli");

    let dry_opts = ReleasePackageOptions {
        version: "3.0.0".to_owned(),
        target_triple: "x86_64-pc-windows-msvc".to_owned(),
        bin_dir,
        out_dir: out_dir.clone(),
        binaries: owned(&["labtether-hub-rs", "labtether-cli-rs"]),
        git_sha: Some("deadbeef01234567".to_owned()),
        dry_run: true,
    };
    let planned = run_package_release(&ws, &dry_opts).expect("dry-run succeeds");
    assert!(!out_dir.exists() && planned.artifacts.len() == 2);

    let manifest = run_package_release(
        &ws,
        &ReleasePackageOptions {
            dry_run: false,
            ..dry_opts
        },
    )
    .expect("staging succeeds");
    assert_eq!(manifest, planned);
    assert_eq!(manifest.schema_version, 1);
    assert_eq!(manifest.gpui_version, "0.3.0");
    assert_eq!(manifest.tls_key_exchange, PQ_TLS_KEY_EXCHANGE);
    assert_eq!(manifest.at_rest_cipher, "AES-256-GCM");

    let hub = "labtether-hub-rs-3.0.0-x86_64-pc-windows-msvc.exe";
    let cli = "labtether-cli-rs-3.0.0-x86_64-pc-windows-msvc.exe";
    let (hub_sha, hub_len) = sha256_file(&out_dir.join(hub)).expect("hash hub");
    let (cli_sha, cli_len) = sha256_file(&out_dir.join(cli)).expect("hash cli");
    assert_eq!((hub_len, cli_len), (9, 3));
    let expected_sums = format!("{cli_sha}  {cli}\n{hub_sha}  {hub}\n");
    let reversed = [manifest.artifacts[1].clone(), manifest.artifacts[0].clone()];
    assert_eq!(format_sha256sums(&reversed), expected_sums);
    assert_eq!(
        fs::read_to_string(out_dir.join(SHA256SUMS_FILENAME)).expect("sums"),
        expected_sums
    );
    let raw = fs::read_to_string(out_dir.join(MANIFEST_FILENAME)).expect("manifest");
    assert_eq!(
        serde_json::from_str::<ReleaseManifest>(&raw).expect("parse"),
        manifest
    );
}
