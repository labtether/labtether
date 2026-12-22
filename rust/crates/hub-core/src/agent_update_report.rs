//! What a device says in its heartbeats about updates of its agent.

use std::collections::BTreeMap;

use labtether_protocol::HeartbeatData;
use serde::{Deserialize, Serialize};

const STANDING_KEY: &str = "agent_update";
const LAST_KEY: &str = "agent_update_last";
const WAITS_KEY: &str = "agent_update_waits";
const MAX_LAST_BYTES: usize = 4 * 1024;
const MAX_WORD_BYTES: usize = 80;
const MAX_MESSAGE_CHARS: usize = 400;

/// Whether the agent can be updated from the Hub, and what else has to be done when not.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateStanding {
    /// By hand and automatically.
    On,
    /// The device allows updates only when a person starts them.
    ByHand,
    /// Turned off on the device.
    Off,
    Container,
    Package,
    /// Its service has no update step.
    Reinstall,
    /// It has no key to check a release with.
    NoKey,
}

impl UpdateStanding {
    fn parse(word: &str) -> Option<Self> {
        Some(match word {
            "on" => Self::On,
            "manual" => Self::ByHand,
            "off" => Self::Off,
            "container" => Self::Container,
            "package" => Self::Package,
            "reinstall" => Self::Reinstall,
            "no_key" => Self::NoKey,
            _ => return None,
        })
    }

    /// Why the Hub cannot update this agent.
    pub fn refusal(self) -> Option<&'static str> {
        match self {
            Self::On | Self::ByHand => None,
            Self::Off => Some("Updates are turned off on this device."),
            Self::Container => Some("Runs in a container. Update it with a newer image."),
            Self::Package => {
                Some("Installed by a package manager. Update it with the package manager.")
            }
            Self::Reinstall => Some("Run the installer once on this device to allow updates."),
            Self::NoKey => Some("This agent has no LabTether release key to check updates with."),
        }
    }
}

/// What a device waits for before its agent restarts for an update.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateWaits {
    /// Commands, package updates, Compose runs and files on their way.
    Work,
    /// Open terminals and screens.
    Sessions,
}

impl UpdateWaits {
    fn parse(word: &str) -> Option<Self> {
        match word {
            "work" => Some(Self::Work),
            "sessions" => Some(Self::Sessions),
            _ => None,
        }
    }
}

/// How the latest update of an agent ended, as the device tells it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateOutcome {
    /// The Hub's mark for the attempt, empty when a person started it on the device.
    pub attempt: String,
    pub from: String,
    pub to: String,
    pub ok: bool,
    pub message: String,
    pub at_unix: i64,
}

/// The update part of a heartbeat.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AgentUpdateReport {
    /// `None` for an agent from before updates existed.
    pub standing: Option<UpdateStanding>,
    pub last: Option<UpdateOutcome>,
    pub waits: Option<UpdateWaits>,
}

impl AgentUpdateReport {
    pub fn of(heartbeat: &HeartbeatData) -> Self {
        let metadata = &heartbeat.metadata;
        Self {
            standing: metadata
                .get(STANDING_KEY)
                .and_then(|word| UpdateStanding::parse(word.trim())),
            last: read_last(metadata),
            waits: metadata
                .get(WAITS_KEY)
                .and_then(|word| UpdateWaits::parse(word.trim())),
        }
    }
}

/// A device can write anything here, so nothing long or unprintable gets through.
fn read_last(metadata: &BTreeMap<String, String>) -> Option<UpdateOutcome> {
    let json = metadata.get(LAST_KEY)?;
    if json.len() > MAX_LAST_BYTES {
        return None;
    }
    let mut last: UpdateOutcome = serde_json::from_str(json).ok()?;
    let is_word = |text: &String| {
        text.len() <= MAX_WORD_BYTES
            && text
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'+'))
    };
    if ![&last.attempt, &last.from, &last.to]
        .into_iter()
        .all(is_word)
    {
        return None;
    }
    let printable = last.message.chars().filter(|c| !c.is_control());
    last.message = printable.take(MAX_MESSAGE_CHARS).collect();
    Some(last)
}
