//! The service that starts the agent, and with it the update step before each start.

use std::fs;
use std::path::Path;
use std::process::{Command, Stdio};

/// Set by the installers in the service, next to the update step.
pub const SERVICE_VARIABLE: &str = "LABTETHER_SERVICE";

const UNIT: &str = "labtether-agent-rs.service";
const UNIT_FILE: &str = "/etc/systemd/system/labtether-agent-rs.service";
const PLIST_FILE: &str = "/Library/LaunchDaemons/com.labtether.agent.plist";
const LAUNCHD_LABEL: &str = "system/com.labtether.agent";
const WINDOWS_SERVICE: &str = "LabTetherAgent";
/// The word in a legacy service/task that has the update step.
const STEP: &str = "start-guard";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Service {
    Systemd,
    Launchd,
    WindowsService,
    Task,
}

impl Service {
    /// The service that started this process, if it has the update step.
    pub fn from_marker(marker: Option<&str>) -> Option<Self> {
        match marker?.trim() {
            "systemd" => Some(Self::Systemd),
            "launchd" => Some(Self::Launchd),
            "windows-service" => Some(Self::WindowsService),
            "task" => Some(Self::Task),
            _ => None,
        }
    }

    /// The service on this device that has the update step, for a command typed by a person.
    pub fn installed() -> Option<Self> {
        let has_step = |path: &str| fs::read_to_string(path).is_ok_and(|text| text.contains(STEP));
        if cfg!(target_os = "linux") {
            has_step(UNIT_FILE).then_some(Self::Systemd)
        } else if cfg!(target_os = "macos") {
            has_step(PLIST_FILE).then_some(Self::Launchd)
        } else {
            installed_windows()
        }
    }

    /// Stops the agent and starts it again.
    pub fn restart(self) -> Result<(), String> {
        match self {
            Self::Systemd => run(&["systemctl", "restart", "--no-block", UNIT])
                .then_some(())
                .ok_or_else(|| "The service of the agent did not restart.".to_owned()),
            Self::Launchd => run(&["launchctl", "kickstart", "-k", LAUNCHD_LABEL])
                .then_some(())
                .ok_or_else(|| "The service of the agent did not restart.".to_owned()),
            Self::WindowsService => restart_windows_service(),
            Self::Task => {
                run(&["schtasks.exe", "/end", "/tn", WINDOWS_SERVICE]);
                run(&["schtasks.exe", "/run", "/tn", WINDOWS_SERVICE])
                    .then_some(())
                    .ok_or_else(|| "The service of the agent did not restart.".to_owned())
            }
        }
    }
}

#[cfg(target_os = "windows")]
fn installed_windows() -> Option<Service> {
    if labtether_agent_windows_sys::query_service_bin_path(WINDOWS_SERVICE)
        .is_ok_and(|bin_path| is_windows_service_bin_path(&bin_path))
    {
        return Some(Service::WindowsService);
    }
    let task = output(&["schtasks.exe", "/query", "/tn", WINDOWS_SERVICE, "/xml"])?;
    task.contains(STEP).then_some(Service::Task)
}

#[cfg(not(target_os = "windows"))]
fn installed_windows() -> Option<Service> {
    let task = output(&["schtasks.exe", "/query", "/tn", WINDOWS_SERVICE, "/xml"])?;
    task.contains(STEP).then_some(Service::Task)
}

#[cfg(target_os = "windows")]
fn restart_windows_service() -> Result<(), String> {
    labtether_agent_windows_sys::restart_service(WINDOWS_SERVICE)
        .map_err(|err| format!("The service of the agent did not restart: {err}"))
}

#[cfg(not(target_os = "windows"))]
fn restart_windows_service() -> Result<(), String> {
    Err("The service of the agent did not restart.".to_owned())
}

/// Checks whether a Windows SCM `lpBinaryPathName` invokes the native `service run` mode
/// in its trailing arguments (after the executable path).
#[cfg_attr(not(any(test, target_os = "windows")), allow(dead_code))]
pub(crate) fn is_windows_service_bin_path(bin_path: &str) -> bool {
    let trimmed = bin_path.trim_start();
    let rest = if let Some(after_open) = trimmed.strip_prefix('"') {
        let Some((_, tail)) = after_open.split_once('"') else {
            return false;
        };
        tail
    } else {
        match trimmed.split_once(char::is_whitespace) {
            Some((_, tail)) => tail,
            None => return false,
        }
    };
    let args: Vec<&str> = rest.split_whitespace().collect();
    args.windows(2)
        .any(|pair| pair[0].eq_ignore_ascii_case("service") && pair[1].eq_ignore_ascii_case("run"))
}

/// Only called with the fixed words above.
#[allow(clippy::disallowed_methods)]
fn command(words: &[&str]) -> Command {
    let program = Path::new(words[0]);
    let mut command = if cfg!(windows) {
        let root = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
        Command::new(Path::new(&root).join("System32").join(program))
    } else {
        Command::new(program)
    };
    command.args(&words[1..]).stdin(Stdio::null());
    command
}

fn run(words: &[&str]) -> bool {
    command(words)
        .stdout(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

fn output(words: &[&str]) -> Option<String> {
    let output = command(words).stderr(Stdio::null()).output().ok()?;
    let bytes = output.status.success().then_some(output.stdout)?;
    // Some versions of schtasks write UTF-16.
    let plain: Vec<u8> = bytes.into_iter().filter(|b| *b != 0).collect();
    Some(String::from_utf8_lossy(&plain).into_owned())
}

#[cfg(test)]
mod tests {
    use super::{Service, is_windows_service_bin_path};

    /// Risk: mistyping the service marker or SCM `binPath` check would disable
    /// self-updates on native Windows Service installs or break legacy tasks.
    #[test]
    fn windows_service_marker_and_bin_path_detection() {
        assert_eq!(
            Service::from_marker(Some("windows-service")),
            Some(Service::WindowsService)
        );
        assert_eq!(Service::from_marker(Some("task")), Some(Service::Task));
        assert_eq!(Service::from_marker(Some("other")), None);

        assert!(is_windows_service_bin_path(
            r#""C:\Program Files\LabTether\labtether-agent-rs.exe" service run"#
        ));
        assert!(is_windows_service_bin_path(
            r"C:\LabTether\labtether-agent-rs.exe SERVICE RUN --name LabTetherAgent"
        ));
        assert!(is_windows_service_bin_path(
            r#""C:\Program Files\LabTether\labtether-agent-rs.exe" --flag service service run"#
        ));
        assert!(!is_windows_service_bin_path(
            r#""C:\service run\labtether-agent-rs.exe""#
        ));
        assert!(!is_windows_service_bin_path(
            r"C:\Program Files\LabTether\labtether-agent-rs.exe"
        ));
        assert!(!is_windows_service_bin_path(
            r#""C:\Program Files\LabTether\labtether-agent-rs.exe" service status"#
        ));
    }
}
