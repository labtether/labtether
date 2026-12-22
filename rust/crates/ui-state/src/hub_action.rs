//! Everything a person can ask the Hub to change, with the words that go with it.
//!
//! `Rights` says who may do which of these, and `hub_calls` in the desktop app sends them. What
//! needs more than one click is a form, in [`crate::forms`].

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

/// What a window on a group does while it is open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GroupWindowKind {
    /// No alerts.
    Silence,
    /// No alerts, actions, schedules or updates.
    Maintenance,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HubAction {
    AcknowledgeAlert(Target),
    Power(Target, PowerAction),
    Container {
        target: Target,
        /// The Docker host it runs on.
        connector_id: String,
        action: ContainerAction,
    },
    RunAction(Target),
    DeleteAction(Target),
    /// The target is called "the link to pve01".
    DeleteLink(Target),
    /// Its devices stay.
    DeleteGroup(Target),
    EndGroupWindow {
        group: Target,
        window_id: String,
        kind: GroupWindowKind,
    },
    EndSilence {
        device: Target,
        silence_id: String,
    },
    SetWebhookEnabled(Target, bool),
    TestWebhook(Target),
    DeleteWebhook(Target),
    SetScheduleEnabled(Target, bool),
    RunSchedule(Target),
    DeleteSchedule(Target),
    SetUserEnabled(Target, bool),
    RevokeApiKey(Target),
    RevokeEnrollmentToken(Target),
    RevokeDeviceAccess(Target),
    TestDockerHost(Target),
    RemoveDockerHost(Target),
    /// The target is one device, or called "3 agents".
    UpdateAgents {
        target: Target,
        asset_ids: Vec<String>,
    },
    CheckAgentRelease(Target),
    SetAutomaticAgentUpdates(Target, bool),
    /// Ends the session of the person who uses the app.
    SignOut(Target),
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
            Self::Container { action, .. } => match action {
                ContainerAction::Start => "Start",
                ContainerAction::Stop => "Stop",
                ContainerAction::Restart => "Restart",
            },
            Self::RunAction(_) | Self::RunSchedule(_) => "Run",
            Self::EndSilence { .. }
            | Self::EndGroupWindow {
                kind: GroupWindowKind::Silence,
                ..
            } => "End silence",
            Self::EndGroupWindow { .. } => "End maintenance",
            Self::SetWebhookEnabled(_, true)
            | Self::SetScheduleEnabled(_, true)
            | Self::SetAutomaticAgentUpdates(_, true) => "Turn on",
            Self::SetWebhookEnabled(_, false)
            | Self::SetScheduleEnabled(_, false)
            | Self::SetAutomaticAgentUpdates(_, false) => "Turn off",
            Self::UpdateAgents { .. } => "Update",
            Self::CheckAgentRelease(_) => "Check now",
            Self::TestWebhook(_) => "Send test",
            Self::DeleteGroup(_)
            | Self::DeleteLink(_)
            | Self::DeleteAction(_)
            | Self::DeleteWebhook(_)
            | Self::DeleteSchedule(_) => "Delete",
            Self::SetUserEnabled(_, true) => "Enable",
            Self::SetUserEnabled(_, false) => "Disable",
            Self::RevokeApiKey(_) | Self::RevokeEnrollmentToken(_) => "Revoke",
            Self::RevokeDeviceAccess(_) => "Revoke access",
            Self::TestDockerHost(_) => "Test",
            Self::RemoveDockerHost(_) => "Remove",
            Self::SignOut(_) => "Sign out",
        }
    }

    /// The word on the button while the Hub has not answered.
    pub const fn busy_label(&self) -> &'static str {
        match self {
            Self::AcknowledgeAlert(_) => "Acknowledging",
            Self::RevokeApiKey(_)
            | Self::RevokeEnrollmentToken(_)
            | Self::RevokeDeviceAccess(_) => "Revoking",
            Self::Container { action, .. } => match action {
                ContainerAction::Start => "Starting",
                ContainerAction::Stop => "Stopping",
                ContainerAction::Restart => "Restarting",
            },
            Self::RunAction(_) | Self::RunSchedule(_) => "Running",
            Self::TestDockerHost(_) => "Testing",
            Self::RemoveDockerHost(_) => "Removing",
            Self::DeleteGroup(_)
            | Self::DeleteLink(_)
            | Self::DeleteAction(_)
            | Self::DeleteWebhook(_)
            | Self::DeleteSchedule(_) => "Deleting",
            Self::SignOut(_) => "Signing out",
            Self::CheckAgentRelease(_) => "Checking",
            _ => "Sending",
        }
    }

    /// Whether the button gets the red style.
    pub const fn is_danger(&self) -> bool {
        matches!(
            self,
            Self::Power(_, PowerAction::Restart | PowerAction::ShutDown)
                | Self::Container {
                    action: ContainerAction::Stop | ContainerAction::Restart,
                    ..
                }
                | Self::SetUserEnabled(_, false)
                | Self::RevokeApiKey(_)
                | Self::RevokeEnrollmentToken(_)
                | Self::RevokeDeviceAccess(_)
                | Self::RemoveDockerHost(_)
                | Self::DeleteGroup(_)
                | Self::DeleteLink(_)
                | Self::DeleteAction(_)
                | Self::DeleteWebhook(_)
                | Self::DeleteSchedule(_)
        )
    }

    /// The question to ask first, or `None` when a click is enough.
    pub fn confirmation(&self) -> Option<Confirmation> {
        let body = match self {
            Self::RevokeApiKey(_) => Some("Anything using this key stops working."),
            Self::RevokeEnrollmentToken(_) => Some("New devices cannot use this token."),
            Self::RevokeDeviceAccess(_) => {
                Some("The device is disconnected now. It needs a new token to connect again.")
            }
            Self::RemoveDockerHost(_) => {
                Some("Its containers leave the list. Nothing changes on the host.")
            }
            Self::DeleteGroup(_) => Some("Its devices stay."),
            Self::DeleteLink(_) => Some("Both devices stay."),
            Self::UpdateAgents { asset_ids, .. } if asset_ids.len() > 1 => Some(
                "First one device, then the others. It stops when one fails. Open terminals close.",
            ),
            Self::UpdateAgents { .. } => Some("The agent restarts. Open terminals close."),
            Self::SetUserEnabled(_, false) => {
                Some("They are signed out, cannot sign in, and their API keys stop working.")
            }
            _ => None,
        };
        let asks = self.is_danger()
            || matches!(
                self,
                Self::RunAction(_) | Self::RunSchedule(_) | Self::UpdateAgents { .. }
            );
        let target = self.target();
        asks.then(|| Confirmation {
            title: match self {
                Self::RevokeDeviceAccess(_) => format!("Revoke access of {target}?"),
                _ => format!("{} {target}?", self.label()),
            },
            body,
        })
    }

    /// Said once the Hub has done it.
    pub fn done_message(&self) -> String {
        let target = self.target();
        match self {
            Self::AcknowledgeAlert(_) => format!("Acknowledged {target}."),
            Self::RevokeApiKey(_) | Self::RevokeEnrollmentToken(_) => format!("Revoked {target}."),
            Self::RevokeDeviceAccess(_) => format!("Revoked access of {target}."),
            Self::Power(_, PowerAction::Restart) => format!("{target} is restarting."),
            Self::Power(_, PowerAction::ShutDown) => format!("{target} is shutting down."),
            Self::Power(_, PowerAction::Wake) => format!("Wake-on-LAN sent to {target}."),
            Self::Container { action, .. } => match action {
                ContainerAction::Start => format!("Started {target}."),
                ContainerAction::Stop => format!("Stopped {target}."),
                ContainerAction::Restart => format!("Restarted {target}."),
            },
            Self::RunAction(_) | Self::RunSchedule(_) => format!("Ran {target}."),
            Self::TestWebhook(_) => format!("{target} took the test."),
            Self::EndSilence { .. }
            | Self::EndGroupWindow {
                kind: GroupWindowKind::Silence,
                ..
            } => format!("Alerts for {target} are on again."),
            Self::EndGroupWindow { .. } => format!("Maintenance ended on {target}."),
            Self::SetWebhookEnabled(_, on) | Self::SetScheduleEnabled(_, on) => {
                let word = if *on { "on" } else { "off" };
                format!("{target} is {word}.")
            }
            Self::SetUserEnabled(_, on) => {
                let word = if *on { "enabled" } else { "disabled" };
                format!("{target} is {word}.")
            }
            Self::TestDockerHost(_) => format!("{target} answered."),
            Self::RemoveDockerHost(_) => format!("Removed {target}."),
            Self::DeleteGroup(_)
            | Self::DeleteLink(_)
            | Self::DeleteAction(_)
            | Self::DeleteWebhook(_)
            | Self::DeleteSchedule(_) => {
                format!("Deleted {target}.")
            }
            Self::UpdateAgents { .. } => format!("Updating {target}."),
            Self::CheckAgentRelease(_) => "Checked for the agent release.".to_owned(),
            Self::SetAutomaticAgentUpdates(_, on) => {
                let word = if *on { "on" } else { "off" };
                format!("{target} are {word}.")
            }
            Self::SignOut(_) => "Signed out.".to_owned(),
        }
    }

    /// Said when the Hub did not do it. The reason follows.
    pub fn failed_message(&self) -> String {
        let target = self.target();
        match self {
            Self::Power(_, PowerAction::Wake) => format!("Could not wake {target}."),
            Self::TestWebhook(_) => format!("The test to {target} failed."),
            Self::RevokeDeviceAccess(_) => format!("Could not revoke access of {target}."),
            Self::EndSilence { .. }
            | Self::EndGroupWindow {
                kind: GroupWindowKind::Silence,
                ..
            } => format!("Could not end the silence of {target}."),
            Self::EndGroupWindow { .. } => format!("Could not end maintenance on {target}."),
            Self::CheckAgentRelease(_) => "Could not check for the agent release.".to_owned(),
            Self::SetWebhookEnabled(_, on)
            | Self::SetScheduleEnabled(_, on)
            | Self::SetAutomaticAgentUpdates(_, on) => {
                let word = if *on { "on" } else { "off" };
                format!("Could not turn {target} {word}.")
            }
            Self::SignOut(_) => "Could not sign out.".to_owned(),
            _ => format!("Could not {} {target}.", self.label().to_lowercase()),
        }
    }

    pub const fn target(&self) -> &Target {
        match self {
            Self::AcknowledgeAlert(target)
            | Self::Power(target, _)
            | Self::Container { target, .. }
            | Self::RunAction(target)
            | Self::EndGroupWindow { group: target, .. }
            | Self::EndSilence { device: target, .. }
            | Self::SetWebhookEnabled(target, _)
            | Self::TestWebhook(target)
            | Self::SetScheduleEnabled(target, _)
            | Self::RunSchedule(target)
            | Self::SetUserEnabled(target, _)
            | Self::RevokeApiKey(target)
            | Self::RevokeEnrollmentToken(target)
            | Self::RevokeDeviceAccess(target)
            | Self::TestDockerHost(target)
            | Self::RemoveDockerHost(target)
            | Self::DeleteGroup(target)
            | Self::DeleteLink(target)
            | Self::DeleteAction(target)
            | Self::DeleteWebhook(target)
            | Self::DeleteSchedule(target)
            | Self::UpdateAgents { target, .. }
            | Self::CheckAgentRelease(target)
            | Self::SetAutomaticAgentUpdates(target, _)
            | Self::SignOut(target) => target,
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
        let container = |action| HubAction::Container {
            target: nas(),
            connector_id: "docker01".to_owned(),
            action,
        };
        for action in [
            HubAction::Power(nas(), PowerAction::Restart),
            HubAction::Power(nas(), PowerAction::ShutDown),
            container(ContainerAction::Stop),
            container(ContainerAction::Restart),
            HubAction::RunAction(nas()),
            HubAction::RevokeApiKey(nas()),
            HubAction::RevokeEnrollmentToken(nas()),
            HubAction::RevokeDeviceAccess(nas()),
            HubAction::RemoveDockerHost(nas()),
            HubAction::DeleteGroup(nas()),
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
