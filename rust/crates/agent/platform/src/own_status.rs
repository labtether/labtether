//! What the agent says about itself to the people at this device: to `labtether-agent-rs status`
//! and to the agent app. It is a small file that everybody at the device may read, so it holds
//! no secrets. While the agent runs it holds a lock beside the file, so a reader knows at once
//! when the agent is gone.

use std::fs::{File, TryLockError};
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::screen::Obstacle;

pub const FILE_NAME: &str = "agent-status.json";
/// Names another place for the file, for an agent in a container and for tests.
pub const FILE_SETTING: &str = "LABTETHER_AGENT_STATUS_FILE";
/// How old the file of a running agent can be where the system has no locks.
pub const STALE_SECONDS: i64 = 90;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Link {
    #[default]
    Connecting,
    Connected,
    Disconnected,
    Stopped,
}

/// Who decides whether somebody may see the screen of this device.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScreenSetting {
    #[default]
    Off,
    /// The person at the device, each time.
    Ask,
    On,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Screen {
    pub setting: ScreenSetting,
    /// Why it cannot be shown now.
    #[serde(default)]
    pub obstacle: Option<Obstacle>,
    /// Whether the system lets the viewer use mouse and keyboard. `None` where it does not say.
    #[serde(default)]
    pub control: Option<bool>,
    /// How many people see the screen now.
    #[serde(default)]
    pub viewers: u32,
}

/// Programs that have a newer version.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Packages {
    /// What looks after them, as people know it: `apt`, `Homebrew`, `Windows Update`.
    pub source: String,
    pub updates: u32,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OwnStatus {
    pub device: String,
    /// The address of the Hub, as a browser opens it.
    pub hub: String,
    #[serde(default)]
    pub version: String,
    #[serde(rename = "state")]
    pub link: Link,
    /// When it connected, or when the connection was lost.
    pub since_unix: Option<i64>,
    pub error: Option<String>,
    /// The Hub does not let this device in; waiting does not help.
    #[serde(default)]
    pub refused: bool,
    /// The Hub has this device already, with other access.
    #[serde(default)]
    pub known_device: bool,
    #[serde(default)]
    pub screen: Screen,
    /// `None` until they were counted, or where the device has none of them.
    #[serde(default)]
    pub packages: Option<Packages>,
    #[serde(default)]
    pub containers_running: Option<u32>,
    /// Whether the agent installs updates of LabTether by itself.
    #[serde(default)]
    pub updates_itself: bool,
    pub updated_unix: i64,
}

/// What the lock beside the file says about the agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Liveness {
    Running,
    Gone,
    /// There is no lock to ask: see [`STALE_SECONDS`].
    Unknown,
}

impl OwnStatus {
    pub fn is_running(&self, now: i64, liveness: Liveness) -> bool {
        self.link != Link::Stopped
            && match liveness {
                Liveness::Running => true,
                Liveness::Gone => false,
                Liveness::Unknown => now - self.updated_unix <= STALE_SECONDS,
            }
    }
}

/// Where the file is, without a setting. Only an administrator can change the folder.
pub fn default_path() -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        let data = std::env::var("ProgramData").ok();
        crate::windows::windows_default_config_dir(data.as_deref())
            .join("public")
            .join(FILE_NAME)
    }
    #[cfg(not(target_os = "windows"))]
    Path::new("/var/run/labtether").join(FILE_NAME)
}

pub fn lock_path(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(".lock");
    PathBuf::from(name)
}

pub fn liveness(path: &Path) -> Liveness {
    let Ok(file) = File::open(lock_path(path)) else {
        return Liveness::Unknown;
    };
    match file.try_lock_shared() {
        Err(TryLockError::WouldBlock) => Liveness::Running,
        Ok(()) => Liveness::Gone,
        Err(TryLockError::Error(_)) => Liveness::Unknown,
    }
}

/// `None` when no agent has started on this device yet.
pub fn read(path: &Path) -> io::Result<Option<(OwnStatus, Liveness)>> {
    match std::fs::read(path) {
        Ok(bytes) => {
            let status = serde_json::from_slice(&bytes)?;
            Ok(Some((status, liveness(path))))
        }
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}
