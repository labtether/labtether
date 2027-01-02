//! Gives the Windows program its icon, and the name that Windows shows in its question for an
//! administrator and in the settings of the taskbar. The manifest comes from GPUI: the rights of
//! the person who starts it, and the scaling of each monitor.

use std::path::Path;

const ICON: &str = "../labtether-desktop/windows/labtether.ico";

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo::rerun-if-changed={ICON}");
    println!("cargo::rerun-if-env-changed=LABTETHER_AGENT_VERSION");
    if !std::env::var("CARGO_CFG_TARGET_OS").is_ok_and(|system| system == "windows") {
        return;
    }
    let setting = |name: &str| std::env::var(name).expect("cargo sets it");
    let version =
        std::env::var("LABTETHER_AGENT_VERSION").unwrap_or_else(|_| setting("CARGO_PKG_VERSION"));
    let icon = Path::new(&setting("CARGO_MANIFEST_DIR")).join(ICON);
    let script = Path::new(&setting("OUT_DIR")).join("agent-app.rc");
    std::fs::write(&script, resources(&icon, &version)).expect("the resources of the program");
    embed_resource::compile(&script, embed_resource::NONE)
        .manifest_required()
        .expect("the icon and the name of the Windows program");
}

fn resources(icon: &Path, version: &str) -> String {
    let icon = icon.display().to_string().replace('\\', "/");
    // Windows wants four numbers: `3.0.0-rc.1` is 3, 0, 0 and nothing more.
    let plain = version.split(['-', '+']).next().unwrap_or(version);
    let mut numbers: Vec<u16> = plain
        .split('.')
        .map(|number| number.parse().unwrap_or(0))
        .collect();
    numbers.resize(4, 0);
    let numbers = numbers
        .iter()
        .map(u16::to_string)
        .collect::<Vec<_>>()
        .join(",");
    format!(
        r#"1 ICON "{icon}"
1 VERSIONINFO
FILEVERSION {numbers}
PRODUCTVERSION {numbers}
FILEOS 0x40004
FILETYPE 0x1
BEGIN
  BLOCK "StringFileInfo"
  BEGIN
    BLOCK "040904B0"
    BEGIN
      VALUE "CompanyName", "Watari Labs Pty Ltd"
      VALUE "FileDescription", "LabTether Agent"
      VALUE "FileVersion", "{version}"
      VALUE "InternalName", "labtether-agent-app"
      VALUE "OriginalFilename", "labtether-agent-app.exe"
      VALUE "ProductName", "LabTether Agent"
      VALUE "ProductVersion", "{version}"
    END
  END
  BLOCK "VarFileInfo"
  BEGIN
    VALUE "Translation", 0x409, 1200
  END
END
"#
    )
}
