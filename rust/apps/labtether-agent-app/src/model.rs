//! What the panel says, made from the file of the agent. No windows in here.

use jiff::Timestamp;
use jiff::tz::TimeZone;
use labtether_agent_platform::own_status::{Link, Liveness, OwnStatus, ScreenSetting};
use labtether_agent_platform::screen::Obstacle;

use crate::system::Look;

/// What the app knows about the agent of this device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Agent {
    /// No agent has run here yet: the app asks for the Hub.
    Missing,
    /// The file is there but cannot be read.
    Unreadable,
    Known(Box<OwnStatus>, Liveness),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mood {
    Good,
    Plain,
    Warning,
    Problem,
}

/// The connection, in two lines.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Headline {
    pub mood: Mood,
    pub word: String,
    pub detail: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub label: String,
    pub value: String,
    pub mood: Mood,
}

impl Row {
    fn new(label: impl Into<String>, value: impl Into<String>, mood: Mood) -> Self {
        Self {
            label: label.into(),
            value: value.into(),
            mood,
        }
    }
}

/// The name that people know the service of the agent by on this system.
const SERVICE: &str = if cfg!(target_os = "linux") {
    "labtether-agent"
} else {
    "Agent service"
};

impl Agent {
    pub fn is_running(&self, now: i64) -> bool {
        matches!(self, Self::Known(status, liveness) if status.is_running(now, *liveness))
    }

    pub fn look(&self, now: i64) -> Look {
        match self {
            Self::Missing => Look::Waiting,
            Self::Known(status, _) if self.is_running(now) => match status.link {
                Link::Connected => Look::Connected,
                Link::Connecting => Look::Waiting,
                Link::Disconnected | Link::Stopped => Look::Problem,
            },
            _ => Look::Problem,
        }
    }

    pub fn headline(&self, now: i64, zone: &TimeZone) -> Headline {
        let status = match self {
            Self::Missing => return headline(Mood::Plain, "Not set up", None),
            Self::Unreadable => {
                let why = "The status of the agent cannot be read. Restart the agent.".to_owned();
                return headline(Mood::Problem, "No status", Some(why));
            }
            Self::Known(status, _) => status,
        };
        if !self.is_running(now) {
            let word = format!("Stopped at {}", clock(status.updated_unix, now, zone));
            return headline(Mood::Problem, &word, None);
        }
        let since = |word: &str| match status.since_unix {
            Some(at) => format!("{word} since {}", clock(at, now, zone)),
            None => word.to_owned(),
        };
        match status.link {
            Link::Connected => headline(
                Mood::Good,
                &since("Connected"),
                Some(host(&status.hub).to_owned()),
            ),
            Link::Connecting => headline(Mood::Plain, "Connecting", status.error.clone()),
            Link::Disconnected | Link::Stopped => {
                let word = if status.refused {
                    "Refused by the Hub".to_owned()
                } else {
                    since("Offline")
                };
                headline(Mood::Problem, &word, status.error.clone())
            }
        }
    }

    /// What this system has to say. A row without an answer is left out.
    pub fn rows(&self, now: i64) -> Vec<Row> {
        let Self::Known(status, _) = self else {
            return Vec::new();
        };
        let is_running = self.is_running(now);
        let mut rows = Vec::new();
        if !cfg!(target_os = "macos") {
            rows.push(if is_running {
                Row::new(SERVICE, "Running", Mood::Plain)
            } else {
                Row::new(SERVICE, "Stopped", Mood::Problem)
            });
        }
        if !is_running {
            return rows;
        }
        rows.extend(screen_rows(status));
        if let Some(running) = status.containers_running {
            rows.push(Row::new(
                "Docker",
                format!("{running} running"),
                Mood::Plain,
            ));
        }
        if let Some(packages) = &status.packages {
            let value = match packages.updates {
                0 => "Up to date".to_owned(),
                1 => "1 update".to_owned(),
                many => format!("{many} updates"),
            };
            rows.push(Row::new(&packages.source, value, Mood::Plain));
        }
        rows
    }
}

fn headline(mood: Mood, word: &str, detail: Option<String>) -> Headline {
    Headline {
        mood,
        word: word.to_owned(),
        detail,
    }
}

fn screen_rows(status: &OwnStatus) -> Vec<Row> {
    let screen = &status.screen;
    let (value, mood) = match (screen.viewers, screen.setting) {
        (1, _) => ("1 person sees it".to_owned(), Mood::Warning),
        (2.., _) => (format!("{} people see it", screen.viewers), Mood::Warning),
        (0, ScreenSetting::Off) => ("Off".to_owned(), Mood::Plain),
        (0, ScreenSetting::Ask) => ("Ask first".to_owned(), Mood::Plain),
        (0, ScreenSetting::On) => ("Without asking".to_owned(), Mood::Plain),
    };
    let mut rows = vec![Row::new("Remote View", value, mood)];
    if screen.setting == ScreenSetting::Off {
        return rows;
    }
    let allowed = |label: &str, is_allowed: bool| {
        if is_allowed {
            Row::new(label, "Allowed", Mood::Plain)
        } else {
            Row::new(label, "Not allowed", Mood::Warning)
        }
    };
    if cfg!(target_os = "macos") {
        match screen.obstacle {
            Some(Obstacle::NoPermission) => rows.push(allowed("Screen Recording", false)),
            None | Some(Obstacle::Locked) => rows.push(allowed("Screen Recording", true)),
            Some(_) => {}
        }
        if let Some(control) = screen.control {
            rows.push(allowed("Accessibility", control));
        }
    }
    match screen.obstacle {
        Some(Obstacle::NoHelper) => {
            rows.push(Row::new("Screen helper", "Not running", Mood::Warning));
        }
        Some(Obstacle::NoTools) => rows.push(Row::new("GStreamer", "Missing", Mood::Warning)),
        Some(Obstacle::NoLibrary) => {
            rows.push(Row::new("libxkbcommon-x11", "Missing", Mood::Warning));
        }
        _ => {}
    }
    rows
}

/// `hub.example.com` from the address of the Hub.
pub fn host(hub: &str) -> &str {
    let rest = hub.split_once("://").map_or(hub, |(_, rest)| rest);
    rest.split(['/', '?']).next().unwrap_or(rest)
}

/// `14:05`, with the date when it was another day.
fn clock(at: i64, now: i64, zone: &TimeZone) -> String {
    let local = |unix: i64| {
        let time = Timestamp::from_second(unix).ok()?;
        Some(time.to_zoned(zone.clone()))
    };
    let (Some(at), Some(now)) = (local(at), local(now)) else {
        return "an unknown time".to_owned();
    };
    if at.date() == now.date() {
        at.strftime("%H:%M").to_string()
    } else {
        at.strftime("%Y-%m-%d %H:%M").to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_800_000_000;

    fn status(link: Link) -> OwnStatus {
        OwnStatus {
            device: "nas01".to_owned(),
            hub: "https://hub.example.com:8443".to_owned(),
            link,
            since_unix: Some(NOW - 60),
            updated_unix: NOW - 3600,
            ..OwnStatus::default()
        }
    }

    fn known(status: OwnStatus, liveness: Liveness) -> Agent {
        Agent::Known(Box::new(status), liveness)
    }

    /// Risk: after a crash the last words in the file are "connected", and the app shows a green
    /// dot for a device that is gone.
    #[test]
    fn a_dead_agent_is_never_connected() {
        let agent = known(status(Link::Connected), Liveness::Gone);
        let said = agent.headline(NOW, &TimeZone::UTC);
        assert_eq!(said.mood, Mood::Problem);
        assert_eq!(said.word, "Stopped at 07:00");
        assert_eq!(agent.look(NOW), Look::Problem);
    }

    /// Risk: the Hub refuses the device, and the app only says that it is offline, so the person
    /// waits for something that never comes.
    #[test]
    fn a_refusal_says_so_with_its_reason() {
        let mut refused = status(Link::Disconnected);
        refused.refused = true;
        refused.error = Some("The token was used already.".to_owned());
        let said = known(refused, Liveness::Running).headline(NOW, &TimeZone::UTC);
        assert_eq!(said.word, "Refused by the Hub");
        assert_eq!(said.detail.as_deref(), Some("The token was used already."));
    }

    /// Risk: somebody watches the screen and the app says "Ask first".
    #[test]
    fn a_viewer_is_named_before_the_setting() {
        let mut watched = status(Link::Connected);
        watched.screen.setting = ScreenSetting::Ask;
        watched.screen.viewers = 1;
        let rows = known(watched, Liveness::Running).rows(NOW);
        let row = rows.iter().find(|row| row.label == "Remote View").unwrap();
        assert_eq!(
            (row.value.as_str(), row.mood),
            ("1 person sees it", Mood::Warning)
        );
    }
}
