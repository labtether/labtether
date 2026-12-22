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
const TASK: &str = "LabTetherAgent";
/// The word in a service that has the update step.
const STEP: &str = "start-guard";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Service {
    Systemd,
    Launchd,
    Task,
}

impl Service {
    /// The service that started this process, if it has the update step.
    pub fn from_marker(marker: Option<&str>) -> Option<Self> {
        match marker?.trim() {
            "systemd" => Some(Self::Systemd),
            "launchd" => Some(Self::Launchd),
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
            let task = output(&["schtasks.exe", "/query", "/tn", TASK, "/xml"])?;
            task.contains(STEP).then_some(Self::Task)
        }
    }

    /// Stops the agent and starts it again.
    pub fn restart(self) -> Result<(), String> {
        let done = match self {
            Self::Systemd => run(&["systemctl", "restart", "--no-block", UNIT]),
            Self::Launchd => run(&["launchctl", "kickstart", "-k", LAUNCHD_LABEL]),
            Self::Task => {
                run(&["schtasks.exe", "/end", "/tn", TASK]);
                run(&["schtasks.exe", "/run", "/tn", TASK])
            }
        };
        done.then_some(())
            .ok_or_else(|| "The service of the agent did not restart.".to_owned())
    }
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
