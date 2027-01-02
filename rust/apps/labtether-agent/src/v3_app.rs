//! The LabTether Agent app beside this agent: where it is, and `labtether-agent-rs app`, which
//! install-agent.sh calls to put it in its place and to start it with the session of each person.
//! On Windows install-agent.ps1 does that itself.

use std::path::{Path, PathBuf};

const PROGRAM: &str = "labtether-agent-app";
const MAC_APP: &str = "/Applications/LabTether Agent.app";

/// Where the installer puts the app, and an update looks for it.
fn place() -> Option<PathBuf> {
    if cfg!(target_os = "macos") {
        return Some(PathBuf::from(MAC_APP));
    }
    let name = format!("{PROGRAM}{}", std::env::consts::EXE_SUFFIX);
    Some(std::env::current_exe().ok()?.with_file_name(name))
}

/// Whether this device has the app, also as a package that nobody opened yet.
pub fn is_installed() -> bool {
    place().is_some_and(|app| app.exists())
        || (cfg!(target_os = "linux") && Path::new("/usr/bin").join(PROGRAM).is_file())
}

#[cfg(unix)]
pub use installer::run;

#[cfg(unix)]
mod installer {
    use std::fs::{self, Permissions};
    use std::io::ErrorKind;
    use std::os::unix::fs::{MetadataExt, PermissionsExt, chown};
    use std::path::{Path, PathBuf};
    use std::process::{Command, ExitCode, Stdio};

    use labtether_agent_core::fsutil;

    use super::{PROGRAM, place};

    const AUTOSTART: &str = "/etc/xdg/autostart/labtether-agent-app.desktop";
    /// A package starts the app itself: the one beside the agent, or else its own.
    const PACKAGED: &str = "/etc/xdg/autostart/com.labtether.agent.app.desktop";
    const LAUNCH_AGENT: &str = "/Library/LaunchAgents/com.labtether.agent.app.plist";
    const LAUNCH_LABEL: &str = "com.labtether.agent.app";

    pub fn run(args: &[String]) -> ExitCode {
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let result = match args[..] {
            ["wanted"] => return ExitCode::from(u8::from(!is_wanted())),
            ["keep"] => as_root().and_then(|app| install(&app, None)),
            ["install", file] => as_root().and_then(|app| install(&app, Some(Path::new(file)))),
            ["remove"] => as_root().and_then(|app| remove(&app)),
            _ => Err("Usage: labtether-agent-rs app wanted|install <file>|keep|remove".to_owned()),
        };
        match result {
            Ok(()) => ExitCode::SUCCESS,
            Err(problem) => {
                eprintln!("{problem}");
                ExitCode::FAILURE
            }
        }
    }

    fn as_root() -> Result<PathBuf, String> {
        if !rustix::process::geteuid().is_root() {
            return Err("Run this command with sudo.".to_owned());
        }
        place().ok_or_else(|| "The folder of this agent is not known.".to_owned())
    }

    /// Whether an installer brings the app without being asked: not to a server without a desktop.
    fn is_wanted() -> bool {
        let has_desktop = || {
            ["/usr/share/xsessions", "/usr/share/wayland-sessions"]
                .iter()
                .filter_map(|folder| fs::read_dir(folder).ok())
                .flat_map(|files| files.flatten())
                .any(|file| file.path().extension().is_some_and(|end| end == "desktop"))
        };
        cfg!(target_os = "macos")
            || place().is_some_and(|app| app.exists())
            || (has_desktop() && !Path::new(PACKAGED).exists())
    }

    /// One that runs notices the new one and goes on as that, also when it started the installer.
    fn install(app: &Path, file: Option<&Path>) -> Result<(), String> {
        if let Some(file) = file {
            let put = if cfg!(target_os = "macos") {
                unpack
            } else {
                copy
            };
            put(file, app).map_err(|error| format!("Cannot install {}: {error}", app.display()))?;
        }
        if !app.exists() {
            return Ok(());
        }
        let (entry, text) = if cfg!(target_os = "macos") {
            let program = app.join("Contents/MacOS").join(PROGRAM);
            (LAUNCH_AGENT, launch_agent(&program))
        } else if Path::new(PACKAGED).exists() {
            return Ok(());
        } else {
            (AUTOSTART, autostart(app))
        };
        fsutil::write_atomic(Path::new(entry), text.as_bytes(), fsutil::PUBLIC)
            .map_err(|error| format!("Cannot write {entry}: {error}"))?;
        if file.is_some() {
            in_mac_session("bootstrap", "", Some(LAUNCH_AGENT));
        }
        Ok(())
    }

    fn remove(app: &Path) -> Result<(), String> {
        in_mac_session("bootout", &format!("/{LAUNCH_LABEL}"), None);
        quiet("pkill", &["-f", &format!("^{}( |/|$)", app.display())]);
        for path in [app, Path::new(LAUNCH_AGENT), Path::new(AUTOSTART)] {
            delete(path).map_err(|error| format!("Cannot remove {}: {error}", path.display()))?;
        }
        if Path::new(PACKAGED).exists() {
            println!(
                "The LabTether Agent app is a package of this system. Remove it with the package manager."
            );
        }
        Ok(())
    }

    fn delete(path: &Path) -> std::io::Result<()> {
        let result = match fs::symlink_metadata(path) {
            Ok(found) if found.is_dir() => fs::remove_dir_all(path),
            Ok(_) => fs::remove_file(path),
            Err(error) => Err(error),
        };
        match result {
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
            other => other,
        }
    }

    fn copy(file: &Path, app: &Path) -> std::io::Result<()> {
        let new = app.with_extension("new");
        delete(&new)?;
        fs::copy(file, &new)?;
        chown(&new, Some(0), Some(0))?;
        fs::set_permissions(&new, Permissions::from_mode(0o755))?;
        fs::rename(&new, app)
    }

    /// The whole folder is swapped: a change inside the one that is there breaks its signature.
    fn unpack(archive: &Path, app: &Path) -> std::io::Result<()> {
        let beside = app.with_file_name(".LabTether Agent.new");
        delete(&beside)?;
        fs::create_dir(&beside)?;
        fs::set_permissions(&beside, Permissions::from_mode(0o700))?;
        let new = beside.join(app.file_name().unwrap_or_default());
        let (archive, folder) = (archive.to_string_lossy(), beside.to_string_lossy());
        let done = quiet(
            "/usr/bin/tar",
            &["-xzf", &archive, "--no-same-owner", "-C", &folder],
        ) && quiet("/bin/chmod", &["-R", "u=rwX,go=rX", &new.to_string_lossy()]);
        let result = if done && new.is_dir() {
            delete(app).and_then(|()| fs::rename(&new, app))
        } else {
            Err(std::io::Error::other("the download has no app in it"))
        };
        delete(&beside)?;
        result
    }

    fn autostart(app: &Path) -> String {
        let app = app.display();
        format!(
            "[Desktop Entry]\nType=Application\nName=LabTether Agent\nTryExec={app}\n\
             Exec={app} --background\nNoDisplay=true\n"
        )
    }

    /// Without `KeepAlive`, which would bring the app back when somebody quits it.
    fn launch_agent(program: &Path) -> String {
        let program = program.display();
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "https://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key><string>{LAUNCH_LABEL}</string>
  <key>ProgramArguments</key><array><string>{program}</string><string>--background</string></array>
  <key>LimitLoadToSessionType</key><string>Aqua</string>
  <key>RunAtLoad</key><true/>
</dict>
</plist>
"#
        )
    }

    /// For the person who is signed in on this Mac now. Others get the app when they sign in.
    fn in_mac_session(action: &str, service: &str, entry: Option<&str>) {
        let person = fs::metadata("/dev/console").map_or(0, |console| console.uid());
        if cfg!(target_os = "macos") && person != 0 {
            let session = format!("gui/{person}{service}");
            let args: Vec<&str> = [action, &session].into_iter().chain(entry).collect();
            quiet("/bin/launchctl", &args);
        }
    }

    /// Only fixed programs of the system, started by root.
    #[allow(clippy::disallowed_methods)]
    fn quiet(program: &str, args: &[&str]) -> bool {
        let mut command = Command::new(program);
        command.args(args).stdin(Stdio::null());
        command.stdout(Stdio::null()).stderr(Stdio::null());
        command.status().is_ok_and(|status| status.success())
    }
}
