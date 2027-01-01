//! From which program Windows starts the service of the agent.
//!
//! systemd and launchd run the earlier program before each start, so a bad update is undone
//! after a stop or a power loss at any moment. Windows starts one program and nothing before it.
//! While an update is open that is `previous.exe`, which is known to work, and the new agent
//! runs under it. The setting is on the disk before the agent's own program changes, and it goes
//! back only when the update ended.

use std::borrow::Cow;
use std::path::Path;

/// `\\?\C:\...` as people, PowerShell and the settings of a service write it.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn plain(path: &Path) -> Cow<'_, str> {
    match path.to_string_lossy() {
        Cow::Borrowed(text) => Cow::Borrowed(text.strip_prefix(r"\\?\").unwrap_or(text)),
        Cow::Owned(text) => Cow::Owned(text.strip_prefix(r"\\?\").unwrap_or(&text).to_owned()),
    }
}

/// The program and the rest of a service's command.
#[cfg_attr(not(any(test, windows)), allow(dead_code))]
pub(crate) fn split(command: &str) -> (&str, &str) {
    let command = command.trim();
    match command.strip_prefix('"') {
        Some(quoted) => quoted.split_once('"').unwrap_or((quoted, "")),
        None => command
            .split_once(char::is_whitespace)
            .unwrap_or((command, "")),
    }
}

/// The same command with another program.
#[cfg_attr(not(any(test, windows)), allow(dead_code))]
fn with_program(command: &str, program: &Path) -> String {
    format!("\"{}\" {}", plain(program), split(command).1.trim())
}

#[cfg(windows)]
mod system {
    use std::io;
    use std::path::Path;

    use labtether_agent_windows_sys::{query_service_bin_path, set_service_bin_path};

    use super::{plain, split, with_program};
    use crate::service::WINDOWS_SERVICE;

    const ERROR_SERVICE_DOES_NOT_EXIST: i32 = 1060;

    /// Whether Windows starts the service from `program`. When it does not say, the answer is
    /// yes, because that program must not be removed then.
    pub fn is_from(program: &Path) -> bool {
        match query_service_bin_path(WINDOWS_SERVICE) {
            Ok(command) => split(&command).0.eq_ignore_ascii_case(&plain(program)),
            Err(err) => err.raw_os_error() != Some(ERROR_SERVICE_DOES_NOT_EXIST),
        }
    }

    /// From its next start on the service runs `program`, also after a power loss.
    pub fn from(program: &Path) -> Result<(), String> {
        let change = || -> io::Result<()> {
            let command = query_service_bin_path(WINDOWS_SERVICE)?;
            set_service_bin_path(WINDOWS_SERVICE, &with_program(&command, program))
        };
        change().map_err(|err| format!("Windows did not change the service of the agent: {err}"))
    }
}

#[cfg(windows)]
pub use system::from;
#[cfg(windows)]
pub(crate) use system::is_from;

/// The other systems start the agent from its own place.
#[cfg(not(windows))]
pub(crate) fn is_from(_program: &Path) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Risk: the service gets a command that Windows cannot start, and the device has no agent
    /// after its next update.
    #[test]
    fn only_the_program_of_the_service_changes() {
        let previous = Path::new(r"\\?\C:\Program Files\LabTether\.labtether-update\previous.exe");
        let own = r#""C:\Program Files\LabTether\labtether-agent-rs.exe" service run"#;
        let on_trial = with_program(own, previous);
        assert_eq!(
            on_trial,
            r#""C:\Program Files\LabTether\.labtether-update\previous.exe" service run"#
        );
        let program = Path::new(r"C:\Program Files\LabTether\labtether-agent-rs.exe");
        assert_eq!(with_program(&on_trial, program), own);
        let bare = r"D:\lt\agent.exe service run --name LabTetherAgent";
        assert_eq!(
            with_program(bare, Path::new(r"D:\lt\previous.exe")),
            r#""D:\lt\previous.exe" service run --name LabTetherAgent"#
        );
    }
}
