//! Windows desktop packaging: PE header magic check, NSIS installer manifest,
//! and JSON signing budget ledger (`windows_signing_plan`) preventing duplicate
//! paid code-signing calls across CI retries.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::{atomic_write_bytes, sha256_file, take_flag_value, validate_safe_token};

const PE_MACHINE_AMD64: u16 = 0x8664;
const PE_MACHINE_ARM64: u16 = 0xAA64;
pub const DEFAULT_MAX_SIGNS_PER_RUN: usize = 4;

/// The Visual C++ runtime. A new Windows does not have it, and we do not install it.
const NOT_ON_A_NEW_WINDOWS: &[u8] = b"vcruntime140";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NsisManifestSpec {
    pub app_name: String,
    pub version: String,
    pub publisher: String,
    pub executable: String,
    pub out_installer: String,
}

impl NsisManifestSpec {
    pub fn desktop(version: &str) -> Result<Self, String> {
        let clean = version.strip_prefix('v').unwrap_or(version);
        validate_safe_token(clean, "version")?;
        Ok(Self {
            app_name: "LabTether".to_owned(),
            version: clean.to_owned(),
            publisher: "LabTether".to_owned(),
            executable: "labtether-desktop.exe".to_owned(),
            out_installer: format!("LabTether-{clean}-windows-x64-setup.exe"),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SigningLedgerEntry {
    pub relative_path: String,
    pub sha256_before: String,
    pub signed: bool,
    pub sha256_after: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WindowsSigningLedger {
    pub schema_version: u32,
    pub version: String,
    pub max_signs_per_run: usize,
    pub entries: BTreeMap<String, SigningLedgerEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SigningAction {
    SignNow,
    SkipAlreadySigned,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlannedSignItem {
    pub relative_path: String,
    pub sha256: String,
    pub action: SigningAction,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WindowsSigningPlan {
    pub version: String,
    pub max_signs_per_run: usize,
    pub planned_signs: usize,
    pub skipped_already_signed: usize,
    pub items: Vec<PlannedSignItem>,
}

/// Verifies `MZ` header, `e_lfanew` PE signature, and x64/ARM64 COFF machine code.
pub fn verify_pe_magic(path: &Path) -> Result<&'static str, String> {
    let bytes = fs::read(path).map_err(|e| format!("read {}: {e}", path.display()))?;
    verify_pe_bytes(&bytes, path)
}

pub fn verify_pe_bytes(bytes: &[u8], path: &Path) -> Result<&'static str, String> {
    if bytes.len() < 64 || &bytes[0..2] != b"MZ" {
        return Err(format!("{} missing MZ DOS header", path.display()));
    }
    let pe_offset = u32::from_le_bytes([bytes[60], bytes[61], bytes[62], bytes[63]]) as usize;
    if pe_offset + 6 > bytes.len() || &bytes[pe_offset..pe_offset + 4] != b"PE\0\0" {
        return Err(format!("{} missing PE\\0\\0 signature", path.display()));
    }
    let machine = u16::from_le_bytes([bytes[pe_offset + 4], bytes[pe_offset + 5]]);
    match machine {
        PE_MACHINE_AMD64 => Ok("x86_64"),
        PE_MACHINE_ARM64 => Ok("aarch64"),
        other => Err(format!(
            "{} has unsupported PE machine 0x{other:04x}",
            path.display()
        )),
    }
}

pub fn generate_nsis_script(spec: &NsisManifestSpec) -> String {
    format!(
        "!define APP_NAME \"{}\"\n\
         !define APP_VERSION \"{}\"\n\
         !define APP_PUBLISHER \"{}\"\n\
         !define APP_EXE \"{}\"\n\
         !define APP_KEY \"Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\${{APP_NAME}}\"\n\
         Name \"${{APP_NAME}} ${{APP_VERSION}}\"\n\
         OutFile \"{}\"\n\
         InstallDir \"$LOCALAPPDATA\\Programs\\LabTether\"\n\
         RequestExecutionLevel user\n\
         Unicode True\n\
         SetCompressor /SOLID lzma\n\n\
         Section \"Install\"\n\
           SetOutPath \"$INSTDIR\"\n\
           File \"${{APP_EXE}}\"\n\
           WriteUninstaller \"$INSTDIR\\Uninstall.exe\"\n\
           CreateShortcut \"$SMPROGRAMS\\LabTether.lnk\" \"$INSTDIR\\${{APP_EXE}}\"\n\
           WriteRegStr HKCU \"${{APP_KEY}}\" \"DisplayName\" \"${{APP_NAME}}\"\n\
           WriteRegStr HKCU \"${{APP_KEY}}\" \"DisplayVersion\" \"${{APP_VERSION}}\"\n\
           WriteRegStr HKCU \"${{APP_KEY}}\" \"Publisher\" \"${{APP_PUBLISHER}}\"\n\
           WriteRegStr HKCU \"${{APP_KEY}}\" \"DisplayIcon\" \"$INSTDIR\\${{APP_EXE}}\"\n\
           WriteRegStr HKCU \"${{APP_KEY}}\" \"InstallLocation\" \"$INSTDIR\"\n\
           WriteRegStr HKCU \"${{APP_KEY}}\" \"UninstallString\" '\"$INSTDIR\\Uninstall.exe\"'\n\
           WriteRegStr HKCU \"${{APP_KEY}}\" \"QuietUninstallString\" '\"$INSTDIR\\Uninstall.exe\" /S'\n\
           WriteRegDWORD HKCU \"${{APP_KEY}}\" \"NoModify\" 1\n\
           WriteRegDWORD HKCU \"${{APP_KEY}}\" \"NoRepair\" 1\n\
         SectionEnd\n\n\
         Section \"Uninstall\"\n\
           Delete \"$SMPROGRAMS\\LabTether.lnk\"\n\
           Delete \"$INSTDIR\\${{APP_EXE}}\"\n\
           Delete \"$INSTDIR\\Uninstall.exe\"\n\
           RMDir \"$INSTDIR\"\n\
           DeleteRegKey HKCU \"${{APP_KEY}}\"\n\
         SectionEnd\n",
        spec.app_name, spec.version, spec.publisher, spec.executable, spec.out_installer
    )
}

/// Refuses a program that only starts where the Visual C++ runtime is installed.
pub fn verify_starts_on_a_new_windows(path: &Path) -> Result<(), String> {
    let bytes = fs::read(path).map_err(|e| format!("read {}: {e}", path.display()))?;
    let needs_runtime = bytes
        .windows(NOT_ON_A_NEW_WINDOWS.len())
        .any(|part| part.eq_ignore_ascii_case(NOT_ON_A_NEW_WINDOWS));
    if needs_runtime {
        return Err(format!(
            "{} needs VCRUNTIME140.dll; build it with target-feature=+crt-static",
            path.display()
        ));
    }
    Ok(())
}

/// Computes a deduplicated signing plan against an existing ledger so CI retries
/// never pay to re-sign binaries whose current bytes were already signed.
pub fn windows_signing_plan(
    version: &str,
    candidates: &[(String, PathBuf)],
    existing_ledger: Option<&WindowsSigningLedger>,
    max_signs_per_run: usize,
) -> Result<WindowsSigningPlan, String> {
    validate_safe_token(version, "version")?;
    let mut items = Vec::with_capacity(candidates.len());
    let mut planned_signs = 0usize;
    let mut skipped_already_signed = 0usize;

    for (rel, full) in candidates {
        verify_pe_magic(full)?;
        verify_starts_on_a_new_windows(full)?;
        let (sha256, _) = sha256_file(full)?;
        let already_signed = existing_ledger
            .and_then(|l| l.entries.get(rel))
            .is_some_and(|e| {
                e.signed
                    && (e.sha256_after.as_deref() == Some(sha256.as_str())
                        || e.sha256_before == sha256)
            });

        let action = if already_signed {
            skipped_already_signed += 1;
            SigningAction::SkipAlreadySigned
        } else {
            planned_signs += 1;
            SigningAction::SignNow
        };
        items.push(PlannedSignItem {
            relative_path: rel.clone(),
            sha256,
            action,
        });
    }

    if planned_signs > max_signs_per_run {
        return Err(format!(
            "windows signing budget exceeded: {planned_signs} binary(s) need signing, cap is {max_signs_per_run}"
        ));
    }

    Ok(WindowsSigningPlan {
        version: version.to_owned(),
        max_signs_per_run,
        planned_signs,
        skipped_already_signed,
        items,
    })
}

pub fn cmd_pack_windows(args: &[String]) -> Result<(), String> {
    let (mut version, mut bin_dir, mut out_dir, mut ledger_path) = (None, None, None, None);
    let mut max_signs = DEFAULT_MAX_SIGNS_PER_RUN;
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
            "--bin-dir" => bin_dir = Some(PathBuf::from(val)),
            "--out-dir" => out_dir = Some(PathBuf::from(val)),
            "--ledger" => ledger_path = Some(PathBuf::from(val)),
            "--max-signs" => {
                max_signs = val
                    .parse::<usize>()
                    .map_err(|_| format!("invalid --max-signs: {val}"))?;
            }
            other => return Err(format!("unknown flag for pack-windows: {other}")),
        }
    }

    let version = version.ok_or("missing required flag --version")?;
    let bin_dir = bin_dir.ok_or("missing required flag --bin-dir")?;
    let out_dir = out_dir.ok_or("missing required flag --out-dir")?;
    let spec = NsisManifestSpec::desktop(&version)?;

    let mut candidates = Vec::new();
    for entry in fs::read_dir(&bin_dir).map_err(|e| format!("read {}: {e}", bin_dir.display()))? {
        let entry = entry.map_err(|e| format!("read entry: {e}"))?;
        let path = entry.path();
        if path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
        {
            let name = entry.file_name().to_string_lossy().into_owned();
            candidates.push((name, path));
        }
    }
    candidates.sort_by(|a, b| a.0.cmp(&b.0));
    if candidates.is_empty() {
        return Err(format!("no .exe binaries found in {}", bin_dir.display()));
    }

    let existing = match &ledger_path {
        Some(p) if p.is_file() => {
            let text = fs::read_to_string(p).map_err(|e| format!("read {}: {e}", p.display()))?;
            Some(
                serde_json::from_str::<WindowsSigningLedger>(&text)
                    .map_err(|e| format!("parse ledger {}: {e}", p.display()))?,
            )
        }
        _ => None,
    };

    let plan = windows_signing_plan(&version, &candidates, existing.as_ref(), max_signs)?;
    let nsis = generate_nsis_script(&spec);

    if dry_run {
        println!(
            "[dry-run] pack-windows {} (sign={}, skipped={})",
            spec.version, plan.planned_signs, plan.skipped_already_signed
        );
        return Ok(());
    }
    fs::create_dir_all(&out_dir).map_err(|e| format!("mkdir {}: {e}", out_dir.display()))?;
    atomic_write_bytes(&out_dir.join("labtether-desktop.nsi"), nsis.as_bytes())?;
    let mut plan_json =
        serde_json::to_string_pretty(&plan).map_err(|e| format!("serialize plan: {e}"))?;
    plan_json.push('\n');
    atomic_write_bytes(
        &out_dir.join("windows-signing-plan.json"),
        plan_json.as_bytes(),
    )?;
    println!(
        "PASS  staged Windows NSIS script + signing plan (sign={}, skipped={})",
        plan.planned_signs, plan.skipped_already_signed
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

    fn minimal_pe(machine: u16, extra: &[u8]) -> Vec<u8> {
        let mut buf = vec![0u8; 0x80];
        buf[0] = b'M';
        buf[1] = b'Z';
        buf[60..64].copy_from_slice(&(0x40u32).to_le_bytes());
        buf[0x40..0x44].copy_from_slice(b"PE\0\0");
        buf[0x44..0x46].copy_from_slice(&machine.to_le_bytes());
        buf.extend_from_slice(extra);
        buf
    }

    /// Risk: retrying a Windows release job could duplicate paid code-signing calls or
    /// attempt to package corrupted/non-PE binaries or unwanted WebView2 installers.
    #[test]
    fn validates_pe_magic_nsis_manifest_and_deduplicates_signing_budget() {
        let root = std::env::temp_dir().join(format!("lt-pack-win-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let _guard = TempDir(root.clone());

        let exe1 = root.join("labtether-desktop.exe");
        let exe2 = root.join("labtether-agent-rs.exe");
        let bad = root.join("not-pe.exe");
        fs::write(&exe1, minimal_pe(PE_MACHINE_AMD64, b"desktop")).unwrap();
        fs::write(&exe2, minimal_pe(PE_MACHINE_ARM64, b"agent")).unwrap();
        fs::write(&bad, [0x7F, b'E', b'L', b'F', 0, 0, 0, 0]).unwrap();

        assert_eq!(verify_pe_magic(&exe1).unwrap(), "x86_64");
        assert_eq!(verify_pe_magic(&exe2).unwrap(), "aarch64");
        assert!(verify_pe_magic(&bad).is_err());

        let spec = NsisManifestSpec::desktop("v3.0.0").unwrap();
        let nsis = generate_nsis_script(&spec);
        assert!(
            nsis.contains("labtether-desktop.exe")
                && !nsis.to_ascii_lowercase().contains("webview2")
        );

        // Risk: the app is missing under "Installed apps", so nobody can remove it there.
        for entry in [
            "\"DisplayName\"",
            "\"UninstallString\"",
            "DeleteRegKey HKCU",
        ] {
            assert!(nsis.contains(entry), "{entry}");
        }

        let (sha1, _) = sha256_file(&exe1).unwrap();
        let mut entries = BTreeMap::new();
        entries.insert(
            "labtether-desktop.exe".to_owned(),
            SigningLedgerEntry {
                relative_path: "labtether-desktop.exe".to_owned(),
                sha256_before: sha1.clone(),
                signed: true,
                sha256_after: Some(sha1),
            },
        );
        let ledger = WindowsSigningLedger {
            schema_version: 1,
            version: "v3.0.0".to_owned(),
            max_signs_per_run: 2,
            entries,
        };

        let candidates = vec![
            ("labtether-desktop.exe".to_owned(), exe1.clone()),
            ("labtether-agent-rs.exe".to_owned(), exe2.clone()),
        ];
        let plan = windows_signing_plan("v3.0.0", &candidates, Some(&ledger), 2).unwrap();
        assert_eq!(plan.skipped_already_signed, 1);
        assert_eq!(plan.planned_signs, 1);
        assert_eq!(plan.items[0].action, SigningAction::SkipAlreadySigned);
        assert_eq!(plan.items[1].action, SigningAction::SignNow);

        // Budget cap rejects excess unsigned binaries.
        assert!(
            windows_signing_plan("v3.0.0", &candidates, None, 1)
                .unwrap_err()
                .contains("budget exceeded")
        );
    }
    /// Risk: a program that needs the Visual C++ runtime is released and does not start on a
    /// new Windows, where that runtime is missing.
    #[test]
    fn a_program_that_needs_the_visual_c_runtime_is_not_packed() {
        let root = std::env::temp_dir().join(format!("lt-pack-crt-{}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        let _guard = TempDir(root.clone());
        let exe = root.join("labtether-desktop.exe");
        let candidates = vec![("labtether-desktop.exe".to_owned(), exe.clone())];

        fs::write(&exe, minimal_pe(PE_MACHINE_AMD64, b"KERNEL32.dll")).unwrap();
        assert!(windows_signing_plan("v3.0.0", &candidates, None, 1).is_ok());
        fs::write(&exe, minimal_pe(PE_MACHINE_AMD64, b"VCRUNTIME140.dll")).unwrap();
        let refused = windows_signing_plan("v3.0.0", &candidates, None, 1).unwrap_err();
        assert!(refused.contains("VCRUNTIME140.dll"), "{refused}");
    }
}
