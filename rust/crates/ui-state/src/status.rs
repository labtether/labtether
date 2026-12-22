//! What the Hub's status words mean, in one place for every page.

use labtether_client_core::connections::ConnectionKind;

/// State of a device. The order puts problems first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum DeviceStatus {
    Offline,
    Degraded,
    /// The Hub has not said, or said something this app does not know.
    Unknown,
    Online,
    /// Turned off on its hypervisor, which is no problem.
    Stopped,
}

impl DeviceStatus {
    pub fn parse(raw: &str) -> Self {
        // Lists of thousands are sorted by this, so it makes no copy of the word.
        let raw = raw.trim();
        let is_one_of = |words: &[&str]| words.iter().any(|word| raw.eq_ignore_ascii_case(word));
        if is_one_of(&["online", "healthy", "ok", "up"]) {
            Self::Online
        } else if is_one_of(&["degraded", "warning", "warn", "error"]) {
            Self::Degraded
        } else if is_one_of(&["offline", "down"]) {
            Self::Offline
        } else if is_one_of(&["stopped"]) {
            Self::Stopped
        } else {
            Self::Unknown
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Offline => "Offline",
            Self::Degraded => "Degraded",
            Self::Unknown => "No check-in yet",
            Self::Online => "Online",
            Self::Stopped => "Stopped",
        }
    }

    pub const fn is_problem(self) -> bool {
        matches!(self, Self::Offline | Self::Degraded)
    }
}

/// State of a service or a health check. The order puts problems first.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum HealthStatus {
    Down,
    Degraded,
    /// No result yet.
    #[default]
    Unknown,
    Up,
    /// Turned off by a person.
    Off,
}

impl HealthStatus {
    pub fn parse(raw: &str) -> Self {
        match normalized(raw).as_str() {
            "up" | "healthy" | "ok" | "online" | "running" | "pass" | "passing" | "succeeded" => {
                Self::Up
            }
            "down" | "failed" | "error" | "offline" | "stopped" | "timeout" | "critical" => {
                Self::Down
            }
            "degraded" | "warning" | "warn" => Self::Degraded,
            _ => Self::Unknown,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Down => "Down",
            Self::Degraded => "Degraded",
            Self::Unknown => "Not checked",
            Self::Up => "Up",
            Self::Off => "Off",
        }
    }

    pub const fn is_problem(self) -> bool {
        matches!(self, Self::Down | Self::Degraded)
    }
}

/// State of a container. The order puts the ones that may need a person first.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum ContainerStatus {
    Restarting,
    Paused,
    Running,
    Stopped,
    #[default]
    Unknown,
}

impl ContainerStatus {
    pub fn parse(raw: &str) -> Self {
        match normalized(raw).as_str() {
            "running" | "healthy" => Self::Running,
            "restarting" => Self::Restarting,
            "paused" => Self::Paused,
            "stopped" | "exited" | "created" | "dead" | "removing" => Self::Stopped,
            _ => Self::Unknown,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Restarting => "Restarting",
            Self::Paused => "Paused",
            Self::Running => "Running",
            Self::Stopped => "Stopped",
            Self::Unknown => "Not reported",
        }
    }
}

/// "Linux" for "linux". A platform this app does not know keeps its own name.
pub fn platform_label(raw: &str) -> String {
    match normalized(raw).as_str() {
        "linux" => "Linux".to_owned(),
        "macos" | "darwin" => "macOS".to_owned(),
        "windows" => "Windows".to_owned(),
        "docker" => "Docker".to_owned(),
        other => match ConnectionKind::parse(other) {
            Some(kind) => kind.label().to_owned(),
            None => raw.trim().to_owned(),
        },
    }
}

/// "Admin" for "admin".
pub fn title_case(raw: &str) -> String {
    let mut chars = raw.trim().chars();
    chars
        .next()
        .map(|first| first.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

fn normalized(raw: &str) -> String {
    raw.trim().to_ascii_lowercase()
}

#[cfg(test)]
mod tests {
    use super::{ContainerStatus, DeviceStatus, HealthStatus};

    /// Risk: a word the app does not know, or no word at all, is shown as an outage and sends
    /// a person looking for a fault that is not there.
    #[test]
    fn unknown_words_are_never_an_outage() {
        for raw in ["", "  ", "pending", "unknown"] {
            assert_eq!(DeviceStatus::parse(raw), DeviceStatus::Unknown);
            assert_eq!(HealthStatus::parse(raw), HealthStatus::Unknown);
            assert_eq!(ContainerStatus::parse(raw), ContainerStatus::Unknown);
        }
        assert_eq!(DeviceStatus::parse(" Offline "), DeviceStatus::Offline);
        assert_eq!(HealthStatus::parse("down"), HealthStatus::Down);
    }
}
