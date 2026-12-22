//! Whether this device lets its agent be updated. The settings of the device decide, and
//! nothing the Hub sends changes them.

use std::fs;
use std::path::Path;

use labtether_release_trust::{TrustError, TrustedKeys};

use crate::Service;

/// `on`, `manual` or `off`.
pub const MODE_VARIABLE: &str = "LABTETHER_UPDATES";
/// The variable of LabTether 2. `false` there means `manual` here.
pub const OLD_VARIABLE: &str = "LABTETHER_AUTO_UPDATE";

/// What the settings of the device allow.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// By hand and automatically.
    On,
    /// Only when a person starts it.
    Manual,
    Off,
}

impl Mode {
    /// A value that cannot be read turns updates off, because someone wanted to limit them.
    pub fn from_settings<'a>(get: impl Fn(&str) -> Option<&'a str>) -> Self {
        let read = |raw: &str| raw.trim().to_ascii_lowercase();
        if let Some(raw) = get(MODE_VARIABLE) {
            return match read(raw).as_str() {
                "on" => Self::On,
                "manual" => Self::Manual,
                "off" => Self::Off,
                other => {
                    log::warn!(
                        "{MODE_VARIABLE}={other:?} is not on, manual or off. Updates are off."
                    );
                    Self::Off
                }
            };
        }
        match get(OLD_VARIABLE).map(read).as_deref() {
            None | Some("true" | "1" | "yes" | "on") => Self::On,
            Some(_) => Self::Manual,
        }
    }
}

/// Whether and how this agent can be updated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Standing {
    Ready(Mode, Service),
    /// Turned off on the device.
    Off,
    /// Updated with a new image.
    Container,
    /// Updated by the package manager.
    Package,
    /// Its service was set up without the update step.
    Reinstall,
    /// This build cannot check a signature.
    NoKey,
}

impl Standing {
    pub fn of_this_agent(
        mode: Mode,
        service: Option<Service>,
        program: &Path,
        keys: Result<&TrustedKeys, &TrustError>,
    ) -> Self {
        let Some(service) = service else {
            return if is_container() {
                Self::Container
            } else if is_packaged(program) {
                Self::Package
            } else {
                Self::Reinstall
            };
        };
        match (mode, keys) {
            (Mode::Off, _) => Self::Off,
            (_, Err(_)) => Self::NoKey,
            (mode, Ok(_)) => Self::Ready(mode, service),
        }
    }

    /// The word the Hub gets with each heartbeat.
    pub fn word(self) -> &'static str {
        match self {
            Self::Ready(Mode::On, _) => "on",
            Self::Ready(..) => "manual",
            Self::Off => "off",
            Self::Container => "container",
            Self::Package => "package",
            Self::Reinstall => "reinstall",
            Self::NoKey => "no_key",
        }
    }

    /// Why an update does not start. `automatic`: nobody pressed a button for it.
    pub fn refusal(self, automatic: bool) -> Option<&'static str> {
        match self {
            Self::Ready(Mode::Manual, _) if automatic => {
                Some("Automatic updates are turned off on this device.")
            }
            Self::Ready(..) => None,
            Self::Off => Some("Updates are turned off on this device."),
            Self::Container => {
                Some("This agent runs in a container. Update it with a newer image.")
            }
            Self::Package => {
                Some("A package manager installed this agent. Update it with the package manager.")
            }
            Self::Reinstall => Some(
                "The service of this agent has no update step. Run the installer once on this device.",
            ),
            Self::NoKey => {
                Some("This agent has no LabTether release key, so it cannot check updates.")
            }
        }
    }
}

fn is_container() -> bool {
    ["/.dockerenv", "/run/.containerenv"]
        .iter()
        .any(|path| Path::new(path).exists())
        || fs::read("/proc/1/environ").is_ok_and(|vars| {
            vars.split(|b| *b == 0)
                .any(|var| var.starts_with(b"container="))
        })
}

fn is_packaged(program: &Path) -> bool {
    const FOLDERS: [&str; 7] = [
        "/usr/bin",
        "/usr/sbin",
        "/usr/lib",
        "/usr/libexec",
        "/nix/store",
        "/opt/homebrew",
        "/usr/local/Cellar",
    ];
    FOLDERS.iter().any(|folder| program.starts_with(folder))
}
