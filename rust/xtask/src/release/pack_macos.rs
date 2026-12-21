//! macOS `.app` bundle staging, hardened-runtime empty `entitlements.plist`,
//! inside-out `codesign`/`notarytool`/`stapler` command planning, and
//! single-frame `zstd -19 --long=26 -T0 --check` updater archive commands.

use std::fs;
use std::path::{Path, PathBuf};

use super::pack_linux::assert_clean_bundle;
use super::{atomic_write_bytes, take_flag_value, validate_safe_token};

const MACHO_MAGICS: [[u8; 4]; 6] = [
    [0xFE, 0xED, 0xFA, 0xCE], // MH_MAGIC
    [0xCE, 0xFA, 0xED, 0xFE], // MH_CIGAM
    [0xFE, 0xED, 0xFA, 0xCF], // MH_MAGIC_64
    [0xCF, 0xFA, 0xED, 0xFE], // MH_CIGAM_64
    [0xCA, 0xFE, 0xBA, 0xBE], // FAT_MAGIC (universal)
    [0xBE, 0xBA, 0xFE, 0xCA], // FAT_CIGAM
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MacosBundleSpec {
    pub app_name: String,
    pub bundle_id: String,
    pub executable: String,
    pub version: String,
    pub min_system_version: String,
}

impl MacosBundleSpec {
    pub fn desktop(version: &str) -> Result<Self, String> {
        let clean = version.strip_prefix('v').unwrap_or(version);
        validate_safe_token(clean, "version")?;
        Ok(Self {
            app_name: "LabTether".to_owned(),
            bundle_id: "com.labtether.desktop".to_owned(),
            executable: "labtether-desktop".to_owned(),
            version: clean.to_owned(),
            min_system_version: "14.0".to_owned(),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandStep {
    pub program: String,
    pub args: Vec<String>,
}

pub fn verify_macho_magic(path: &Path) -> Result<(), String> {
    let bytes = fs::read(path).map_err(|e| format!("read {}: {e}", path.display()))?;
    if bytes.len() < 4 || !MACHO_MAGICS.iter().any(|m| bytes[..4] == *m) {
        return Err(format!(
            "{} is not a valid Mach-O or universal binary",
            path.display()
        ));
    }
    Ok(())
}

pub fn generate_info_plist(spec: &MacosBundleSpec) -> String {
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \
         \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
         <plist version=\"1.0\">\n\
         <dict>\n\
           <key>CFBundleDevelopmentRegion</key>\n\
           <string>en</string>\n\
           <key>CFBundleDisplayName</key>\n\
           <string>{}</string>\n\
           <key>CFBundleExecutable</key>\n\
           <string>{}</string>\n\
           <key>CFBundleIdentifier</key>\n\
           <string>{}</string>\n\
           <key>CFBundleInfoDictionaryVersion</key>\n\
           <string>6.0</string>\n\
           <key>CFBundleName</key>\n\
           <string>{}</string>\n\
           <key>CFBundlePackageType</key>\n\
           <string>APPL</string>\n\
           <key>CFBundleShortVersionString</key>\n\
           <string>{}</string>\n\
           <key>CFBundleVersion</key>\n\
           <string>{}</string>\n\
           <key>LSMinimumSystemVersion</key>\n\
           <string>{}</string>\n\
           <key>NSHighResolutionCapable</key>\n\
           <true/>\n\
         </dict>\n\
         </plist>\n",
        spec.app_name,
        spec.executable,
        spec.bundle_id,
        spec.app_name,
        spec.version,
        spec.version,
        spec.min_system_version,
    )
}

/// Hardened-runtime empty entitlements plist with zero JIT or library-validation exceptions.
pub fn generate_empty_entitlements_plist() -> &'static str {
    "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
     <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \
     \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
     <plist version=\"1.0\">\n\
     <dict/>\n\
     </plist>\n"
}

pub fn stage_app_bundle(
    spec: &MacosBundleSpec,
    binary_path: &Path,
    out_dir: &Path,
) -> Result<(PathBuf, PathBuf), String> {
    verify_macho_magic(binary_path)?;
    let app_dir = out_dir.join(format!("{}.app", spec.app_name));
    let macos_dir = app_dir.join("Contents/MacOS");
    let resources_dir = app_dir.join("Contents/Resources");
    fs::create_dir_all(&macos_dir).map_err(|e| format!("mkdir {}: {e}", macos_dir.display()))?;
    fs::create_dir_all(&resources_dir)
        .map_err(|e| format!("mkdir {}: {e}", resources_dir.display()))?;

    let dst_bin = macos_dir.join(&spec.executable);
    fs::copy(binary_path, &dst_bin).map_err(|e| format!("copy binary: {e}"))?;
    set_exec_mode(&dst_bin)?;

    let info_plist = generate_info_plist(spec);
    atomic_write_bytes(&app_dir.join("Contents/Info.plist"), info_plist.as_bytes())?;

    let entitlements_path = out_dir.join("entitlements.plist");
    atomic_write_bytes(
        &entitlements_path,
        generate_empty_entitlements_plist().as_bytes(),
    )?;
    assert_clean_bundle(&app_dir)?;
    Ok((app_dir, entitlements_path))
}

/// Builds inside-out `codesign`, `notarytool`, and `stapler` steps for a `.app` bundle.
pub fn build_inside_out_signing_plan(
    app_bundle: &Path,
    entitlements_plist: &Path,
    identity: &str,
    notary_zip: &Path,
    notary_profile: Option<&str>,
) -> Result<Vec<CommandStep>, String> {
    if identity.trim().is_empty() {
        return Err("signing identity must not be empty".to_owned());
    }
    if !app_bundle.is_dir() {
        return Err(format!(
            "app bundle directory not found: {}",
            app_bundle.display()
        ));
    }

    let mut nested = Vec::new();
    collect_signable_nested(app_bundle, &mut nested)?;
    // Deepest path components first so nested dylibs/helpers are signed before outer bundle.
    nested.sort_by(|a, b| {
        b.components()
            .count()
            .cmp(&a.components().count())
            .then_with(|| a.cmp(b))
    });

    let mut steps = Vec::new();
    for target in nested {
        steps.push(codesign_step(&target, entitlements_plist, identity));
    }
    steps.push(codesign_step(app_bundle, entitlements_plist, identity));
    steps.push(CommandStep {
        program: "codesign".to_owned(),
        args: vec![
            "--verify".to_owned(),
            "--deep".to_owned(),
            "--strict".to_owned(),
            app_bundle.display().to_string(),
        ],
    });
    steps.push(CommandStep {
        program: "ditto".to_owned(),
        args: vec![
            "-c".to_owned(),
            "-k".to_owned(),
            "--keepParent".to_owned(),
            app_bundle.display().to_string(),
            notary_zip.display().to_string(),
        ],
    });

    let mut notary_args = vec![
        "notarytool".to_owned(),
        "submit".to_owned(),
        notary_zip.display().to_string(),
        "--wait".to_owned(),
    ];
    if let Some(profile) = notary_profile.filter(|s| !s.trim().is_empty()) {
        notary_args.push("--keychain-profile".to_owned());
        notary_args.push(profile.to_owned());
    }
    steps.push(CommandStep {
        program: "xcrun".to_owned(),
        args: notary_args,
    });
    steps.push(CommandStep {
        program: "xcrun".to_owned(),
        args: vec![
            "stapler".to_owned(),
            "staple".to_owned(),
            app_bundle.display().to_string(),
        ],
    });
    Ok(steps)
}

fn codesign_step(target: &Path, entitlements_plist: &Path, identity: &str) -> CommandStep {
    CommandStep {
        program: "codesign".to_owned(),
        args: vec![
            "--force".to_owned(),
            "--options".to_owned(),
            "runtime".to_owned(),
            "--timestamp".to_owned(),
            "--entitlements".to_owned(),
            entitlements_plist.display().to_string(),
            "--sign".to_owned(),
            identity.to_owned(),
            target.display().to_string(),
        ],
    }
}

fn collect_signable_nested(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
    let entries = fs::read_dir(dir).map_err(|e| format!("read {}: {e}", dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("read entry in {}: {e}", dir.display()))?;
        let path = entry.path();
        let meta =
            fs::symlink_metadata(&path).map_err(|e| format!("lstat {}: {e}", path.display()))?;
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.file_type().is_dir() {
            collect_signable_nested(&path, out)?;
        } else if meta.file_type().is_file() && verify_macho_magic(&path).is_ok() {
            out.push(path);
        }
    }
    Ok(())
}

/// Builds the single-frame `zstd -19 --long=26 -T0 --check` updater `.app.tar.zst` commands.
pub fn updater_tar_zst_commands(
    app_bundle: &Path,
    out_archive: &Path,
) -> Result<(CommandStep, CommandStep), String> {
    let parent = app_bundle
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let app_name = app_bundle
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or("app bundle path missing filename")?;
    let tar_path = out_archive.with_extension("");
    let tar_step = CommandStep {
        program: "tar".to_owned(),
        args: vec![
            "-C".to_owned(),
            parent.display().to_string(),
            "-cf".to_owned(),
            tar_path.display().to_string(),
            app_name.to_owned(),
        ],
    };
    let zstd_step = CommandStep {
        program: "zstd".to_owned(),
        args: vec![
            "-19".to_owned(),
            "--long=26".to_owned(),
            "-T0".to_owned(),
            "--check".to_owned(),
            "-f".to_owned(),
            tar_path.display().to_string(),
            "-o".to_owned(),
            out_archive.display().to_string(),
        ],
    };
    Ok((tar_step, zstd_step))
}

pub fn cmd_pack_macos(args: &[String]) -> Result<(), String> {
    let (mut version, mut binary, mut out_dir, mut identity) = (None, None, None, None);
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
            "--binary" => binary = Some(PathBuf::from(val)),
            "--out-dir" => out_dir = Some(PathBuf::from(val)),
            "--identity" => identity = Some(val),
            other => return Err(format!("unknown flag for pack-macos: {other}")),
        }
    }
    let spec = MacosBundleSpec::desktop(&version.ok_or("missing required flag --version")?)?;
    let binary = binary.ok_or("missing required flag --binary")?;
    let out_dir = out_dir.ok_or("missing required flag --out-dir")?;
    verify_macho_magic(&binary)?;

    if dry_run {
        println!(
            "[dry-run] pack-macos {}.app ({})",
            spec.app_name, spec.version
        );
        return Ok(());
    }
    let (app_dir, entitlements) = stage_app_bundle(&spec, &binary, &out_dir)?;
    let archive_path = out_dir.join(format!(
        "{}-{}-darwin-universal.app.tar.zst",
        spec.app_name, spec.version
    ));
    let (tar_step, zstd_step) = updater_tar_zst_commands(&app_dir, &archive_path)?;
    if let Some(id) = identity.as_deref() {
        let notary_zip = out_dir.join(format!("{}-{}.zip", spec.app_name, spec.version));
        let steps = build_inside_out_signing_plan(&app_dir, &entitlements, id, &notary_zip, None)?;
        println!(
            "PASS  planned {} inside-out signing/notarization step(s) for {}",
            steps.len(),
            app_dir.display()
        );
    }
    println!(
        "PASS  staged {} (entitlements: {}, archive: {} -> {})",
        app_dir.display(),
        entitlements.display(),
        tar_step.program,
        zstd_step.program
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

    /// Risk: signing outer `.app` before nested Mach-O helpers, relaxing hardened-runtime
    /// entitlements, or using non-standard updater compression breaks Apple notarization.
    #[test]
    fn stages_app_empty_entitlements_inside_out_plan_and_zstd_args() {
        let root = std::env::temp_dir().join(format!("lt-pack-macos-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let _guard = TempDir(root.clone());

        let bin = root.join("labtether-desktop");
        fs::write(&bin, [0xCA, 0xFE, 0xBA, 0xBE, 0, 0, 0, 2]).unwrap();
        let spec = MacosBundleSpec::desktop("v3.0.0").unwrap();
        let (app_dir, entitlements) = stage_app_bundle(&spec, &bin, &root).expect("stage app");

        let ent_xml = fs::read_to_string(&entitlements).unwrap();
        assert!(ent_xml.contains("<dict/>"));
        assert!(!ent_xml.contains("disable-library-validation") && !ent_xml.contains("allow-jit"));

        let helper_dir = app_dir.join("Contents/Helpers");
        fs::create_dir_all(&helper_dir).unwrap();
        let helper = helper_dir.join("helper-bin");
        fs::write(&helper, [0xCF, 0xFA, 0xED, 0xFE, 0, 0, 0, 0]).unwrap();

        let plan = build_inside_out_signing_plan(
            &app_dir,
            &entitlements,
            "Developer ID Application: Demo Org (TEAM123456)",
            &root.join("LabTether.zip"),
            Some("notary-demo"),
        )
        .expect("build signing plan");

        let helper_pos = plan
            .iter()
            .position(|s| {
                s.program == "codesign" && s.args.iter().any(|a| a.ends_with("helper-bin"))
            })
            .expect("helper signed");
        let app_pos = plan
            .iter()
            .position(|s| {
                s.program == "codesign"
                    && s.args.contains(&"--options".to_owned())
                    && s.args.last().is_some_and(|a| a.ends_with("LabTether.app"))
            })
            .expect("app signed");
        assert!(
            helper_pos < app_pos,
            "nested binaries must be signed before outer .app"
        );
        assert!(
            plan.iter().any(|s| s.program == "xcrun"
                && s.args.first().map(String::as_str) == Some("notarytool"))
        );
        assert!(
            plan.iter()
                .any(|s| s.program == "xcrun"
                    && s.args.first().map(String::as_str) == Some("stapler"))
        );

        let (_, zstd) = updater_tar_zst_commands(
            &app_dir,
            &root.join("LabTether-v3.0.0-darwin-universal.app.tar.zst"),
        )
        .unwrap();
        assert_eq!(zstd.program, "zstd");
        for flag in ["-19", "--long=26", "-T0", "--check"] {
            assert!(zstd.args.contains(&flag.to_owned()), "missing {flag}");
        }
    }
}
