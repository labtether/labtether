//! Desktop artifact smoke verification (`cargo xtask smoke-desktop`).
//!
//! Pure-Rust artifact verification checking executable magic (ELF / Mach-O / PE),
//! clean GPUI bundle (zero webview/Chromium/Electron files), and `--version` output.

use std::path::{Path, PathBuf};
use std::process::Command;

use super::pack_linux::{assert_clean_bundle, verify_elf_magic};
use super::pack_macos::verify_macho_magic;
use super::pack_windows::verify_pe_magic;
use super::take_flag_value;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DesktopPlatform {
    Linux,
    Macos,
    Windows,
}

impl DesktopPlatform {
    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "linux" => Ok(Self::Linux),
            "macos" | "darwin" => Ok(Self::Macos),
            "windows" | "win32" | "win64" => Ok(Self::Windows),
            other => Err(format!("unsupported platform for smoke-desktop: {other}")),
        }
    }

    pub fn host() -> Self {
        if cfg!(target_os = "macos") {
            Self::Macos
        } else if cfg!(target_os = "windows") {
            Self::Windows
        } else {
            Self::Linux
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SmokeDesktopOptions {
    pub binary: PathBuf,
    pub bundle_dir: Option<PathBuf>,
    pub platform: DesktopPlatform,
    pub expected_version: Option<String>,
    pub exec_version: bool,
    pub dry_run: bool,
}

pub fn verify_binary_magic(
    binary: &Path,
    platform: DesktopPlatform,
) -> Result<&'static str, String> {
    if !binary.is_file() {
        return Err(format!("desktop binary not found: {}", binary.display()));
    }
    match platform {
        DesktopPlatform::Linux => {
            verify_elf_magic(binary)?;
            Ok("ELF")
        }
        DesktopPlatform::Macos => {
            verify_macho_magic(binary)?;
            Ok("Mach-O")
        }
        DesktopPlatform::Windows => {
            let arch = verify_pe_magic(binary)?;
            Ok(match arch {
                "aarch64" => "PE/ARM64",
                _ => "PE/x86_64",
            })
        }
    }
}

pub fn verify_version_output(
    binary: &Path,
    expected_version: Option<&str>,
) -> Result<String, String> {
    let out = Command::new(binary)
        .arg("--version")
        .output()
        .map_err(|e| format!("run {} --version: {e}", binary.display()))?;
    if !out.status.success() {
        return Err(format!(
            "{} --version exited with {}: {}",
            binary.display(),
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    let text = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    if text.is_empty() {
        return Err(format!(
            "{} --version returned empty stdout",
            binary.display()
        ));
    }
    if let Some(want) = expected_version {
        let bare = want.strip_prefix('v').unwrap_or(want);
        if !text.contains(want) && !text.contains(bare) {
            return Err(format!(
                "version output '{text}' does not contain expected version '{want}'"
            ));
        }
    }
    Ok(text)
}

pub fn run_smoke_desktop(opts: &SmokeDesktopOptions) -> Result<String, String> {
    let magic = verify_binary_magic(&opts.binary, opts.platform)?;
    if let Some(dir) = &opts.bundle_dir {
        assert_clean_bundle(dir)?;
    } else if let Some(parent) = opts.binary.parent().filter(|p| p.is_dir()) {
        assert_clean_bundle(parent)?;
    }

    let version_line = if opts.exec_version {
        Some(verify_version_output(
            &opts.binary,
            opts.expected_version.as_deref(),
        )?)
    } else {
        None
    };

    Ok(match version_line {
        Some(v) => format!("magic={magic} clean_bundle=true version='{v}'"),
        None => format!("magic={magic} clean_bundle=true"),
    })
}

pub fn cmd_smoke_desktop(args: &[String]) -> Result<(), String> {
    let (mut binary, mut bundle_dir, mut expected_version) = (None, None, None);
    let mut platform = DesktopPlatform::host();
    let mut exec_version = false;
    let mut dry_run = false;

    let mut idx = 0;
    while idx < args.len() {
        match args[idx].as_str() {
            "--exec-version" => {
                exec_version = true;
                idx += 1;
            }
            "--dry-run" => {
                dry_run = true;
                idx += 1;
            }
            _ => {
                let (flag, val) = take_flag_value(args, &mut idx)?;
                match flag {
                    "--binary" => binary = Some(PathBuf::from(val)),
                    "--bundle-dir" => bundle_dir = Some(PathBuf::from(val)),
                    "--platform" => platform = DesktopPlatform::parse(&val)?,
                    "--expected-version" => expected_version = Some(val),
                    other => return Err(format!("unknown flag for smoke-desktop: {other}")),
                }
            }
        }
    }

    let binary = binary.ok_or(
        "usage: cargo xtask smoke-desktop --binary <path> [--bundle-dir <dir>] [--platform linux|macos|windows] [--expected-version <ver>] [--exec-version] [--dry-run]",
    )?;
    if dry_run {
        println!(
            "[dry-run] smoke-desktop binary={} platform={platform:?}",
            binary.display()
        );
        return Ok(());
    }

    let opts = SmokeDesktopOptions {
        binary,
        bundle_dir,
        platform,
        expected_version,
        exec_version,
        dry_run,
    };
    let summary = run_smoke_desktop(&opts)?;
    println!("PASS  smoke-desktop ({summary})");
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    struct TempDir(PathBuf);
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// Risk: shipping a cross-platform binary with wrong executable format, bundled webview
    /// leftovers, or broken `--version` output would fail on user workstations.
    #[test]
    fn checks_magic_clean_bundle_and_version_output() {
        let root = std::env::temp_dir().join(format!("lt-smoke-desktop-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let clean_dir = root.join("clean");
        fs::create_dir_all(&clean_dir).unwrap();
        let _guard = TempDir(root.clone());

        let elf = clean_dir.join("labtether-desktop");
        fs::write(&elf, [0x7F, b'E', b'L', b'F', 2, 1, 1, 0]).unwrap();
        let summary = run_smoke_desktop(&SmokeDesktopOptions {
            binary: elf.clone(),
            bundle_dir: Some(clean_dir.clone()),
            platform: DesktopPlatform::Linux,
            expected_version: None,
            exec_version: false,
            dry_run: false,
        })
        .expect("valid ELF clean bundle");
        assert!(summary.contains("magic=ELF") && summary.contains("clean_bundle=true"));

        // Mismatched platform magic fails.
        assert!(verify_binary_magic(&elf, DesktopPlatform::Macos).is_err());
        assert!(verify_binary_magic(&elf, DesktopPlatform::Windows).is_err());

        // Dirty bundle fails.
        let dirty_dir = root.join("dirty");
        fs::create_dir_all(&dirty_dir).unwrap();
        let dirty_bin = dirty_dir.join("labtether-desktop");
        fs::write(&dirty_bin, [0x7F, b'E', b'L', b'F', 2, 1, 1, 0]).unwrap();
        fs::write(dirty_dir.join("icudtl.dat"), b"chromium").unwrap();
        assert!(
            run_smoke_desktop(&SmokeDesktopOptions {
                binary: dirty_bin,
                bundle_dir: Some(dirty_dir),
                platform: DesktopPlatform::Linux,
                expected_version: None,
                exec_version: false,
                dry_run: false,
            })
            .unwrap_err()
            .contains("icudtl.dat")
        );

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let script = root.join("fake-desktop.sh");
            fs::write(&script, "#!/bin/sh\necho 'labtether-desktop 3.0.0'\n").unwrap();
            fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
            let out = verify_version_output(&script, Some("v3.0.0")).unwrap();
            assert_eq!(out, "labtether-desktop 3.0.0");
            assert!(verify_version_output(&script, Some("v9.9.9")).is_err());
        }
    }
}
