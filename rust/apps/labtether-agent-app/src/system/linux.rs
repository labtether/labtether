//! Linux: an icon in the top bar or the panel of the desktop, over D-Bus.
//!
//! One thread holds the connection to the session bus for as long as the app runs. The icon is a
//! `StatusNotifierItem`, which KDE, Xfce, Cinnamon, MATE, LXQt and waybar show by themselves and
//! GNOME with the AppIndicator extension, which Ubuntu has on from the start.

pub mod admin;
mod backdrop;
mod bus;
mod icon;
mod item;
mod menu;
mod place;
mod title_bar;
mod wayland;
mod x11;

use std::path::{Path, PathBuf};

pub use bus::{Tray, only_one};
pub use place::{as_panel, hold, place};
pub use title_bar::title_bar;

use super::{Command, Setup};

const SETUP_FOLDER: &str = "/usr/lib/labtether-agent/setup";
const INSTALLER: &str = "install-agent.sh";
const AGENT: &str = "labtether-agent-rs";
const UNIT: &str = "/etc/systemd/system/labtether-agent-rs.service";
/// Where the installer and the packages put the agent.
const AGENT_FOLDERS: [&str; 3] = ["/usr/local/bin", "/opt/labtether/bin", "/usr/bin"];

/// The installer is started by its own path and not through `bash`, because that path is what
/// polkit finds our question by.
pub fn setup_command(setup: &Setup) -> Result<Command, String> {
    let folder = Path::new(SETUP_FOLDER);
    let installer = folder.join(INSTALLER);
    if !installer.is_file() {
        return Err(format!(
            "The installer is missing from {SETUP_FOLDER}. Install the LabTether Agent package again."
        ));
    }
    Ok((installer, setup_args(folder, setup)))
}

fn setup_args(folder: &Path, setup: &Setup) -> Vec<String> {
    let mut args = vec![
        "--from".to_owned(),
        folder.display().to_string(),
        "--hub-url".to_owned(),
        setup.hub_url.clone(),
        "--token-file".to_owned(),
        setup.token_file.display().to_string(),
    ];
    if !setup.fingerprint.is_empty() {
        args.extend(["--ca-fingerprint".to_owned(), setup.fingerprint.clone()]);
    }
    args
}

/// The agent that is installed on this device: the one that its service starts.
pub fn agent_program() -> Option<PathBuf> {
    let of_service = std::fs::read_to_string(UNIT)
        .ok()
        .and_then(|unit| program_of(&unit));
    of_service
        .into_iter()
        .chain(AGENT_FOLDERS.iter().map(|it| Path::new(it).join(AGENT)))
        .find(|program| program.is_file())
}

fn program_of(unit: &str) -> Option<PathBuf> {
    let line = unit
        .lines()
        .find_map(|line| line.strip_prefix("ExecStart="))?;
    let program = Path::new(line.split_whitespace().next()?);
    (program.is_absolute() && program.ends_with(AGENT)).then(|| program.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Risk: the agent was installed with `--install-dir`, and the app tells an old copy in
    /// another folder to change the settings.
    #[test]
    fn the_service_says_which_agent_it_is() {
        let unit =
            "[Service]\nExecStartPre=-/bin/sh -c 'x'\nExecStart=/srv/lt/labtether-agent-rs\n";
        assert_eq!(
            program_of(unit),
            Some(PathBuf::from("/srv/lt/labtether-agent-rs"))
        );
        assert_eq!(program_of("[Service]\nExecStart=/bin/sh -c x\n"), None);
    }
}
