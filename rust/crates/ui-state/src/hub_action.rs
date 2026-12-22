//! Everything a person can ask the Hub to change, with the words that go with it.
//!
//! The desktop app decides in one place (`hub_calls`) which of these it can send. The rest
//! stay hidden.

use std::fmt;

/// What a power action does to a device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PowerAction {
    Restart,
    ShutDown,
    Wake,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContainerAction {
    Start,
    Stop,
    Restart,
}

/// What a [`HubAction`] is aimed at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub id: String,
    pub name: String,
}

impl Target {
    pub fn new(id: impl Into<String>, name: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
        }
    }
}

impl fmt::Display for Target {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.name)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HubAction {
    AcknowledgeAlert(Target),
    Power(Target, PowerAction),
    Container(Target, ContainerAction),
    RunAction(Target),
    SetMaintenance(Target, bool),
    SetWebhookEnabled(Target, bool),
    TestWebhook(Target),
    SetScheduleEnabled(Target, bool),
    RunSchedule(Target),
    SetUserEnabled(Target, bool),
    RevokeApiKey(Target),
    RevokeEnrollmentToken(Target),
}

/// The question asked before an action that a stray click must not start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Confirmation {
    pub title: String,
    pub body: Option<&'static str>,
}

impl HubAction {
    /// The word on the button or menu item.
    pub const fn label(&self) -> &'static str {
        match self {
            Self::AcknowledgeAlert(_) => "Acknowledge",
            Self::Power(_, PowerAction::Restart) => "Restart",
            Self::Power(_, PowerAction::ShutDown) => "Shut down",
            Self::Power(_, PowerAction::Wake) => "Wake",
            Self::Container(_, ContainerAction::Start) => "Start",
            Self::Container(_, ContainerAction::Stop) => "Stop",
            Self::Container(_, ContainerAction::Restart) => "Restart",
            Self::RunAction(_) | Self::RunSchedule(_) => "Run",
            Self::SetMaintenance(_, true) => "Start maintenance",
            Self::SetMaintenance(_, false) => "End maintenance",
            Self::SetWebhookEnabled(_, true) | Self::SetScheduleEnabled(_, true) => "Turn on",
            Self::SetWebhookEnabled(_, false) | Self::SetScheduleEnabled(_, false) => "Turn off",
            Self::TestWebhook(_) => "Send test",
            Self::SetUserEnabled(_, true) => "Enable",
            Self::SetUserEnabled(_, false) => "Disable",
            Self::RevokeApiKey(_) | Self::RevokeEnrollmentToken(_) => "Revoke",
        }
    }

    /// The word on the button while the Hub has not answered.
    pub const fn busy_label(&self) -> &'static str {
        match self {
            Self::AcknowledgeAlert(_) => "Acknowledging",
            Self::RevokeApiKey(_) | Self::RevokeEnrollmentToken(_) => "Revoking",
            _ => "Sending",
        }
    }

    /// Whether the button gets the red style.
    pub const fn is_danger(&self) -> bool {
        matches!(
            self,
            Self::Power(_, PowerAction::Restart | PowerAction::ShutDown)
                | Self::Container(_, ContainerAction::Stop | ContainerAction::Restart)
                | Self::SetUserEnabled(_, false)
                | Self::RevokeApiKey(_)
                | Self::RevokeEnrollmentToken(_)
        )
    }

    /// The question to ask first, or `None` when a click is enough.
    pub fn confirmation(&self) -> Option<Confirmation> {
        let body = match self {
            Self::RevokeApiKey(_) => Some("Anything using this key stops working."),
            Self::RevokeEnrollmentToken(_) => Some("New devices cannot use this token."),
            Self::SetUserEnabled(_, false) => Some("They are signed out and cannot sign in."),
            _ => None,
        };
        let asks = self.is_danger() || matches!(self, Self::RunAction(_) | Self::RunSchedule(_));
        asks.then(|| Confirmation {
            title: format!("{} {}?", self.label(), self.target()),
            body,
        })
    }

    /// Said once the Hub has done it.
    pub fn done_message(&self) -> String {
        let target = self.target();
        match self {
            Self::AcknowledgeAlert(_) => format!("Acknowledged {target}."),
            Self::RevokeApiKey(_) | Self::RevokeEnrollmentToken(_) => format!("Revoked {target}."),
            Self::Power(..) | Self::Container(..) => {
                format!("{} sent to {target}.", self.label())
            }
            Self::RunAction(_) | Self::RunSchedule(_) => format!("Started {target}."),
            Self::TestWebhook(_) => format!("Test sent to {target}."),
            Self::SetMaintenance(_, on) => {
                let word = if *on { "started" } else { "ended" };
                format!("Maintenance {word} on {target}.")
            }
            Self::SetWebhookEnabled(_, on) | Self::SetScheduleEnabled(_, on) => {
                let word = if *on { "on" } else { "off" };
                format!("{target} is {word}.")
            }
            Self::SetUserEnabled(_, on) => {
                let word = if *on { "enabled" } else { "disabled" };
                format!("{target} is {word}.")
            }
        }
    }

    /// Said when the Hub did not do it. The reason follows.
    pub fn failed_message(&self) -> String {
        let target = self.target();
        match self {
            Self::TestWebhook(_) => format!("Could not send a test to {target}."),
            Self::SetMaintenance(_, on) => {
                let word = if *on { "start" } else { "end" };
                format!("Could not {word} maintenance on {target}.")
            }
            Self::SetWebhookEnabled(_, on) | Self::SetScheduleEnabled(_, on) => {
                let word = if *on { "on" } else { "off" };
                format!("Could not turn {target} {word}.")
            }
            _ => format!("Could not {} {target}.", self.label().to_lowercase()),
        }
    }

    pub const fn target(&self) -> &Target {
        match self {
            Self::AcknowledgeAlert(target)
            | Self::Power(target, _)
            | Self::Container(target, _)
            | Self::RunAction(target)
            | Self::SetMaintenance(target, _)
            | Self::SetWebhookEnabled(target, _)
            | Self::TestWebhook(target)
            | Self::SetScheduleEnabled(target, _)
            | Self::RunSchedule(target)
            | Self::SetUserEnabled(target, _)
            | Self::RevokeApiKey(target)
            | Self::RevokeEnrollmentToken(target) => target,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{ContainerAction, HubAction, PowerAction, Target};

    /// Risk: a stray click restarts a machine, stops a container or revokes a key.
    #[test]
    fn everything_that_interrupts_a_person_asks_first_and_names_the_target() {
        let nas = || Target::new("n1", "nas01");
        for action in [
            HubAction::Power(nas(), PowerAction::Restart),
            HubAction::Power(nas(), PowerAction::ShutDown),
            HubAction::Container(nas(), ContainerAction::Stop),
            HubAction::Container(nas(), ContainerAction::Restart),
            HubAction::RunAction(nas()),
            HubAction::RevokeApiKey(nas()),
            HubAction::RevokeEnrollmentToken(nas()),
            HubAction::SetUserEnabled(nas(), false),
        ] {
            let asked = action.confirmation().expect("asks first");
            assert!(asked.title.contains("nas01"), "{}", asked.title);
        }
        let restart = HubAction::Power(nas(), PowerAction::Restart);
        assert_eq!(restart.confirmation().unwrap().title, "Restart nas01?");
        assert_eq!(restart.failed_message(), "Could not restart nas01.");
    }
}
