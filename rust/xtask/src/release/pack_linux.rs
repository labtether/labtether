//! Linux desktop/server packaging helpers (`.deb` zstd -19, `.rpm`, `.AppImage`)
//! and clean-bundle verification rejecting webview/Chromium/Electron files.

use std::fs;
use std::path::{Path, PathBuf};

use super::{atomic_write_bytes, take_flag_value, validate_safe_token};

pub const ELF_MAGIC: [u8; 4] = [0x7F, b'E', b'L', b'F'];

const FORBIDDEN_BUNDLE_PATTERNS: &[&str] = &[
    "libwebkit2gtk",
    "libjavascriptcoregtk",
    "webkitwebprocess",
    "webkitnetworkprocess",
    "libcef",
    "chromium",
    "electron",
    "icudtl.dat",
    "v8_context_snapshot",
    "snapshot_blob.bin",
    "webview",
    "webview2loader",
    ".asar",
    "chrome-sandbox",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinuxPackageSpec {
    pub package_name: String,
    pub version: String,
    pub arch: String,
    pub binary_name: String,
    pub maintainer: String,
    pub homepage: String,
    pub summary: String,
}

impl LinuxPackageSpec {
    pub fn desktop(version: &str, arch: &str) -> Result<Self, String> {
        let clean_ver = version.strip_prefix('v').unwrap_or(version);
        validate_safe_token(clean_ver, "version")?;
        let deb_arch = normalize_linux_arch(arch)?;
        Ok(Self {
            package_name: "labtether-desktop".to_owned(),
            version: clean_ver.to_owned(),
            arch: deb_arch.to_owned(),
            binary_name: "labtether-desktop".to_owned(),
            maintainer: "LabTether Maintainers <maintainers@example.com>".to_owned(),
            homepage: "https://github.com/labtether/labtether".to_owned(),
            summary: "LabTether native GPUI desktop client".to_owned(),
        })
    }
}

pub fn normalize_linux_arch(arch: &str) -> Result<&'static str, String> {
    match arch.trim().to_ascii_lowercase().as_str() {
        "amd64" | "x86_64" => Ok("amd64"),
        "arm64" | "aarch64" => Ok("arm64"),
        other => Err(format!("unsupported Linux package arch: {other}")),
    }
}

pub fn rpm_arch_for(deb_arch: &str) -> Result<&'static str, String> {
    match normalize_linux_arch(deb_arch)? {
        "amd64" => Ok("x86_64"),
        "arm64" => Ok("aarch64"),
        _ => unreachable!(),
    }
}

pub fn verify_elf_magic(path: &Path) -> Result<(), String> {
    let bytes = fs::read(path).map_err(|e| format!("read {}: {e}", path.display()))?;
    if bytes.len() < 4 || bytes[..4] != ELF_MAGIC {
        return Err(format!("{} is not a valid ELF binary", path.display()));
    }
    Ok(())
}

/// Rejects any Chromium, Electron, or WebKit/WebView artifacts in a GPUI bundle.
pub fn assert_clean_bundle(dir: &Path) -> Result<(), String> {
    if !dir.is_dir() {
        return Err(format!("bundle directory not found: {}", dir.display()));
    }
    let mut violations = Vec::new();
    scan_forbidden(dir, dir, &mut violations)?;
    if violations.is_empty() {
        return Ok(());
    }
    violations.sort();
    Err(format!(
        "bundle contains forbidden webview/Chromium artifact(s): {}",
        violations.join(", ")
    ))
}

fn scan_forbidden(root: &Path, dir: &Path, out: &mut Vec<String>) -> Result<(), String> {
    let entries = fs::read_dir(dir).map_err(|e| format!("read {}: {e}", dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("read entry in {}: {e}", dir.display()))?;
        let path = entry.path();
        let rel = path
            .strip_prefix(root)
            .unwrap_or(&path)
            .to_string_lossy()
            .replace('\\', "/");
        let lower_name = entry.file_name().to_string_lossy().to_ascii_lowercase();
        if FORBIDDEN_BUNDLE_PATTERNS
            .iter()
            .any(|pat| lower_name.contains(pat))
        {
            out.push(rel);
            continue;
        }
        let meta =
            fs::symlink_metadata(&path).map_err(|e| format!("lstat {}: {e}", path.display()))?;
        if meta.file_type().is_dir() {
            scan_forbidden(root, &path, out)?;
        }
    }
    Ok(())
}

pub fn generate_deb_control(spec: &LinuxPackageSpec, installed_kb: u64) -> String {
    // `-` starts the part after 3.0.0 for Debian, `~` the part before it.
    let deb_ver = spec.version.replace('-', "~");
    format!(
        "Package: {}\n\
         Version: {}\n\
         Section: net\n\
         Priority: optional\n\
         Architecture: {}\n\
         Installed-Size: {}\n\
         Depends: libfontconfig1, libxkbcommon0, libxkbcommon-x11-0\n\
         Maintainer: {}\n\
         Homepage: {}\n\
         Description: {}\n \
         Native Rust and GPUI desktop application for LabTether.\n",
        spec.package_name,
        deb_ver,
        spec.arch,
        installed_kb.max(1),
        spec.maintainer,
        spec.homepage,
        spec.summary,
    )
}

pub fn deb_build_command_args(stage_dir: &Path, out_deb: &Path) -> Vec<String> {
    vec![
        "-Z".to_owned(),
        "zstd".to_owned(),
        "-z".to_owned(),
        "19".to_owned(),
        "--root-owner-group".to_owned(),
        "--build".to_owned(),
        stage_dir.display().to_string(),
        out_deb.display().to_string(),
    ]
}

pub fn generate_desktop_entry(spec: &LinuxPackageSpec) -> String {
    format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Name=LabTether\n\
         Comment={}\n\
         Exec={}\n\
         Icon=labtether\n\
         Terminal=false\n\
         Categories=Network;System;Monitor;\n",
        spec.summary, spec.binary_name
    )
}

pub fn generate_rpm_spec(spec: &LinuxPackageSpec) -> Result<String, String> {
    let rpm_ver = spec.version.replace('-', "~");
    let rpm_arch = rpm_arch_for(&spec.arch)?;
    Ok(format!(
        "Name: {}\n\
         Version: {rpm_ver}\n\
         Release: 1%{{?dist}}\n\
         Summary: {}\n\
         License: Apache-2.0\n\
         URL: {}\n\
         BuildArch: {rpm_arch}\n\
         Requires: fontconfig, libxkbcommon, libxkbcommon-x11\n\
         Source0: {}\n\
         Source1: labtether.desktop\n\n\
         %description\n\
         Native Rust and GPUI desktop application for LabTether.\n\n\
         %install\n\
         install -Dm0755 %{{SOURCE0}} %{{buildroot}}/usr/bin/{}\n\
         install -Dm0644 %{{SOURCE1}} %{{buildroot}}/usr/share/applications/labtether.desktop\n\n\
         %files\n\
         %attr(0755, root, root) /usr/bin/{}\n\
         %attr(0644, root, root) /usr/share/applications/labtether.desktop\n",
        spec.package_name,
        spec.summary,
        spec.homepage,
        spec.binary_name,
        spec.binary_name,
        spec.binary_name
    ))
}

pub fn stage_deb_tree(
    spec: &LinuxPackageSpec,
    binary_path: &Path,
    stage_dir: &Path,
) -> Result<PathBuf, String> {
    verify_elf_magic(binary_path)?;
    let bytes = fs::metadata(binary_path)
        .map_err(|e| format!("stat {}: {e}", binary_path.display()))?
        .len();
    let debian_dir = stage_dir.join("DEBIAN");
    let bin_dir = stage_dir.join("usr/bin");
    let apps_dir = stage_dir.join("usr/share/applications");
    fs::create_dir_all(&debian_dir).map_err(|e| format!("mkdir {}: {e}", debian_dir.display()))?;
    fs::create_dir_all(&bin_dir).map_err(|e| format!("mkdir {}: {e}", bin_dir.display()))?;
    fs::create_dir_all(&apps_dir).map_err(|e| format!("mkdir {}: {e}", apps_dir.display()))?;

    let dst_bin = bin_dir.join(&spec.binary_name);
    fs::copy(binary_path, &dst_bin).map_err(|e| format!("copy binary: {e}"))?;
    set_exec_mode(&dst_bin)?;
    let control = generate_deb_control(spec, bytes.div_ceil(1024));
    atomic_write_bytes(&debian_dir.join("control"), control.as_bytes())?;
    let desktop = generate_desktop_entry(spec);
    atomic_write_bytes(&apps_dir.join("labtether.desktop"), desktop.as_bytes())?;
    assert_clean_bundle(stage_dir)?;
    Ok(stage_dir.to_path_buf())
}

const DEFAULT_APP_ICON_SVG: &str = "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"64\" height=\"64\" viewBox=\"0 0 64 64\"><rect width=\"64\" height=\"64\" rx=\"12\" fill=\"#0f172a\"/></svg>\n";

pub fn stage_appdir_with_icon(
    spec: &LinuxPackageSpec,
    binary_path: &Path,
    appdir: &Path,
    icon_path: Option<&Path>,
) -> Result<PathBuf, String> {
    verify_elf_magic(binary_path)?;
    let bin_dir = appdir.join("usr/bin");
    let icon_dir = appdir.join("usr/share/icons/hicolor/scalable/apps");
    fs::create_dir_all(&bin_dir).map_err(|e| format!("mkdir {}: {e}", bin_dir.display()))?;
    fs::create_dir_all(&icon_dir).map_err(|e| format!("mkdir {}: {e}", icon_dir.display()))?;
    let dst_bin = bin_dir.join(&spec.binary_name);
    fs::copy(binary_path, &dst_bin).map_err(|e| format!("copy binary: {e}"))?;
    set_exec_mode(&dst_bin)?;

    let icon_bytes = match icon_path {
        Some(p) => fs::read(p).map_err(|e| format!("read icon {}: {e}", p.display()))?,
        None => DEFAULT_APP_ICON_SVG.as_bytes().to_vec(),
    };
    atomic_write_bytes(&appdir.join("labtether.svg"), &icon_bytes)?;
    atomic_write_bytes(&icon_dir.join("labtether.svg"), &icon_bytes)?;

    let desktop = generate_desktop_entry(spec);
    atomic_write_bytes(&appdir.join("labtether.desktop"), desktop.as_bytes())?;
    let apprun = format!(
        "#!/bin/sh\nset -eu\nHERE=\"$(dirname \"$(readlink -f \"$0\")\")\"\nexec \"${{HERE}}/usr/bin/{}\" \"$@\"\n",
        spec.binary_name
    );
    let apprun_path = appdir.join("AppRun");
    atomic_write_bytes(&apprun_path, apprun.as_bytes())?;
    set_exec_mode(&apprun_path)?;
    assert_clean_bundle(appdir)?;
    Ok(appdir.to_path_buf())
}

pub fn cmd_pack_linux(args: &[String]) -> Result<(), String> {
    let (mut version, mut arch, mut binary, mut out_dir, mut icon) = (None, None, None, None, None);
    let mut dry_run = false;
    let mut idx = 0;
    while idx < args.len() {
        if args[idx] == "--dry-run" {
            dry_run = true;
            idx += 1;
            continue;
        }
        let (flag, val) = take_flag_value(args, &mut idx)?;
        match flag {
            "--version" => version = Some(val),
            "--arch" => arch = Some(val),
            "--binary" => binary = Some(PathBuf::from(val)),
            "--out-dir" => out_dir = Some(PathBuf::from(val)),
            "--icon" => icon = Some(PathBuf::from(val)),
            other => return Err(format!("unknown flag for pack-linux: {other}")),
        }
    }
    let spec = LinuxPackageSpec::desktop(
        &version.ok_or("missing required flag --version")?,
        &arch.ok_or("missing required flag --arch")?,
    )?;
    let binary = binary.ok_or("missing required flag --binary")?;
    let out_dir = out_dir.ok_or("missing required flag --out-dir")?;
    verify_elf_magic(&binary)?;
    let rpm_spec = generate_rpm_spec(&spec)?;

    if dry_run {
        println!(
            "[dry-run] pack-linux {} {} ({} bytes spec)",
            spec.version,
            spec.arch,
            rpm_spec.len()
        );
        return Ok(());
    }
    let deb_stage = out_dir.join(format!("deb-{}-{}", spec.version, spec.arch));
    let out_deb = out_dir.join(format!(
        "{}_{}_{}.deb",
        spec.package_name, spec.version, spec.arch
    ));
    let deb_cmd = deb_build_command_args(&deb_stage, &out_deb);
    let appdir = out_dir.join(format!("LabTether-{}-{}.AppDir", spec.version, spec.arch));
    stage_deb_tree(&spec, &binary, &deb_stage)?;
    stage_appdir_with_icon(&spec, &binary, &appdir, icon.as_deref())?;
    atomic_write_bytes(
        &out_dir.join(format!("{}.spec", spec.package_name)),
        rpm_spec.as_bytes(),
    )?;
    println!(
        "PASS  staged Linux deb/rpm/AppImage metadata in {} (dpkg-deb {})",
        out_dir.display(),
        deb_cmd.join(" ")
    );
    Ok(())
}

#[cfg(unix)]
fn set_exec_mode(path: &Path) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o755))
        .map_err(|e| format!("chmod {}: {e}", path.display()))
}

#[cfg(not(unix))]
fn set_exec_mode(_path: &Path) -> Result<(), String> {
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

    /// Risk: stray WebKit/Chromium/Electron libraries or malformed package metadata
    /// could bloat Linux GPUI packages or break `.deb`/`.rpm`/`.AppImage` installation.
    #[test]
    fn stages_clean_linux_bundles_and_rejects_webview_artifacts() {
        let root = std::env::temp_dir().join(format!("lt-pack-linux-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let _guard = TempDir(root.clone());

        let bin = root.join("labtether-desktop");
        fs::write(&bin, [0x7F, b'E', b'L', b'F', 2, 1, 1, 0]).unwrap();

        let spec = LinuxPackageSpec::desktop("v3.0.0-rc.1", "x86_64").unwrap();
        let deb_stage = root.join("deb");
        stage_deb_tree(&spec, &bin, &deb_stage).expect("stage deb");
        let control = fs::read_to_string(deb_stage.join("DEBIAN/control")).unwrap();
        assert!(control.contains("Architecture: amd64"));
        assert!(control.contains("Version: 3.0.0~rc.1"));
        assert!(control.contains("Depends: libfontconfig1, libxkbcommon0, libxkbcommon-x11-0"));

        let args = deb_build_command_args(&deb_stage, &root.join("out.deb"));
        assert!(args.windows(2).any(|w| w == ["-Z", "zstd"]));
        assert!(args.windows(2).any(|w| w == ["-z", "19"]));

        let rpm = generate_rpm_spec(&spec).unwrap();
        assert!(rpm.contains("Version: 3.0.0~rc.1") && rpm.contains("BuildArch: x86_64"));
        assert!(rpm.contains("Requires: fontconfig, libxkbcommon, libxkbcommon-x11"));
        assert!(rpm.contains("%install"));

        let appdir = root.join("LabTether.AppDir");
        stage_appdir_with_icon(&spec, &bin, &appdir, None).expect("stage appdir");
        assert!(appdir.join("AppRun").is_file());
        assert!(appdir.join("labtether.svg").is_file());
        assert!(
            appdir
                .join("usr/share/icons/hicolor/scalable/apps/labtether.svg")
                .is_file()
        );
        assert!(assert_clean_bundle(&appdir).is_ok());

        // Injecting a webview library must fail clean-bundle check.
        fs::write(appdir.join("libwebkit2gtk-4.1.so"), b"fake").unwrap();
        assert!(
            assert_clean_bundle(&appdir)
                .unwrap_err()
                .contains("libwebkit2gtk")
        );
    }
}
