//! What the agent and its helper say to each other about the screen of this device.
//!
//! The agent runs as a service and cannot reach the screen of a person. The program that can
//! is the helper, `labtether-agent-rs screen`, which runs in the session of the person who is
//! signed in. The helper listens and the agent connects, so that no other person gets a door
//! to the agent. Each question is a connection of its own: one line of JSON with an [`Ask`],
//! answered with one line with a [`State`]. After an open screen come parts with a [`part_head`]
//! from the helper, and the bytes of the viewer, as they are, from the agent.

mod place;

use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use serde::{Deserialize, Serialize};

/// Standalone Remote View helper binary installed beside `labtether-agent-rs`.
#[cfg(windows)]
pub const HELPER_BINARY_NAME: &str = "labtether-screen-helper.exe";
#[cfg(not(windows))]
pub const HELPER_BINARY_NAME: &str = "labtether-screen-helper";

/// Resolves the sibling `labtether-screen-helper` binary next to `agent_exe`.
pub fn sibling_screen_helper(agent_exe: &Path) -> PathBuf {
    agent_exe.with_file_name(HELPER_BINARY_NAME)
}

/// Delegates `labtether-agent-rs screen` to a sibling `labtether-screen-helper` binary when the
/// agent itself was built headless without the `screen` feature.
pub fn run_sibling_screen_helper() -> ExitCode {
    let Ok(current) = std::env::current_exe() else {
        eprintln!("labtether-agent-rs: cannot locate the current executable path");
        return ExitCode::FAILURE;
    };
    let helper = sibling_screen_helper(&current);
    if !helper.is_file() {
        eprintln!(
            "labtether-agent-rs: Remote View requires {HELPER_BINARY_NAME} installed beside \
             labtether-agent-rs (or a build with --features screen)"
        );
        return ExitCode::FAILURE;
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;

        // Fixed sibling helper binary beside `current_exe()`, matching `screen_stream::become_helper`.
        #[allow(clippy::disallowed_methods)]
        let err = Command::new(&helper).exec();
        eprintln!(
            "labtether-agent-rs: failed to exec {}: {err}",
            helper.display()
        );
        ExitCode::FAILURE
    }
    #[cfg(not(unix))]
    {
        // Fixed sibling helper binary beside `current_exe()`, matching `screen_stream::become_helper`.
        #[allow(clippy::disallowed_methods)]
        match Command::new(&helper).status() {
            Ok(status) if status.success() => ExitCode::SUCCESS,
            Ok(status) => ExitCode::from(status.code().unwrap_or(1) as u8),
            Err(err) => {
                eprintln!(
                    "labtether-agent-rs: failed to start {}: {err}",
                    helper.display()
                );
                ExitCode::FAILURE
            }
        }
    }
}

#[cfg(unix)]
pub use place::own_socket;
pub use place::{Helper, helper};
#[cfg(target_os = "windows")]
pub use place::{is_helper_pipe, own_pipe};

/// Longest line in either direction.
pub const MAX_LINE_BYTES: usize = 4 * 1024;
/// Longest part from the helper. It cuts what is longer.
pub const MAX_PART_BYTES: usize = 256 * 1024;
/// Bytes for the viewer.
pub const DATA: u8 = 0;
/// Why the screen closes, in words for a person. Nothing comes after it.
pub const END: u8 = 1;
pub const HEAD_BYTES: usize = 5;

/// The first bytes of a part: what it is and how long it is.
pub fn part_head(kind: u8, length: usize) -> [u8; HEAD_BYTES] {
    let [a, b, c, d] = (length as u32).to_be_bytes();
    [kind, a, b, c, d]
}

/// Reads what [`part_head`] made. `None` when the helper would send too much.
pub fn read_part_head([kind, a, b, c, d]: [u8; HEAD_BYTES]) -> Option<(u8, usize)> {
    let length = u32::from_be_bytes([a, b, c, d]) as usize;
    (length <= MAX_PART_BYTES).then_some((kind, length))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Ask {
    /// Whether the screen can be shown. Nothing is captured for it.
    State,
    Open(Order),
}

/// Who wants to see the screen.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Order {
    /// The name that the person at the device reads.
    pub person: String,
    /// Mouse, keyboard and clipboard, too.
    pub control: bool,
    /// The person at the device has to allow it first.
    pub ask: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct State {
    pub obstacle: Option<Obstacle>,
    /// The system asks the person at the device each time, whatever the setting says.
    pub asks: bool,
    /// Whether the system lets the viewer use mouse and keyboard. `None` where it does not say,
    /// and from a helper that is older than this field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub control: Option<bool>,
}

/// Why the screen of this device cannot be shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Obstacle {
    /// The device is at its login screen, or has none.
    Nobody,
    NoHelper,
    /// macOS has not been told that LabTether may record the screen.
    NoPermission,
    /// A program that Wayland needs is not installed.
    NoTools,
    /// Linux cannot open a window without a library that is not installed.
    NoLibrary,
    Locked,
}

impl Obstacle {
    /// How the agent names it to the Hub, behind `remote_view.`.
    pub const fn word(self) -> &'static str {
        match self {
            Self::Nobody => "nobody",
            Self::NoHelper => "no_helper",
            Self::NoPermission => "no_permission",
            Self::NoTools => "no_tools",
            Self::NoLibrary => "no_library",
            Self::Locked => "locked",
        }
    }

    /// For the person who wants to see the screen. It has to fit into 123 bytes.
    pub const fn say(self) -> &'static str {
        match self {
            Self::Nobody => "Nobody is signed in on this device, so there is no screen to show.",
            Self::NoHelper => {
                "The screen helper of LabTether does not run for the person who is signed in."
            }
            Self::NoPermission => {
                "This Mac does not let LabTether record its screen. System Settings > Privacy & Security allows it."
            }
            Self::NoTools => {
                "This device needs GStreamer with its PipeWire plugin to show its screen."
            }
            Self::NoLibrary => "This device needs the library libxkbcommon-x11 to show its screen.",
            Self::Locked => "The screen of this device is locked.",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Risk: headless `labtether-agent-rs screen` fails to find the sibling helper binary.
    #[test]
    fn sibling_screen_helper_replaces_only_the_executable_name() {
        let helper = sibling_screen_helper(Path::new("/usr/local/bin/labtether-agent-rs"));
        assert_eq!(
            helper,
            PathBuf::from("/usr/local/bin").join(HELPER_BINARY_NAME)
        );
    }
}
