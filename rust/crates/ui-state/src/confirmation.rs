//! The question before something that cannot be undone, or that interrupts a person.

use crate::{GuestAction, HubAction, PowerAction};

/// The question asked before an action that a stray click must not start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Confirmation {
    pub title: String,
    pub body: Option<&'static str>,
}

impl HubAction {
    /// The question to ask first, or `None` when a click is enough.
    pub fn confirmation(&self) -> Option<Confirmation> {
        if let Self::Device(action) = self {
            return action.confirmation();
        }
        if let Self::SignIn(action) = self {
            return Some(action.confirmation());
        }
        let body = match self {
            Self::Docker(action) => return action.confirmation(),
            Self::RevokeApiKey(_) => Some("Anything using this key stops working."),
            Self::RevokeEnrollmentToken(_) => Some("New devices cannot use this token."),
            Self::RevokeDeviceAccess(_) => {
                Some("The device is disconnected now. It needs a new token to connect again.")
            }
            Self::RemoveDevice(_) => Some(
                "Its alerts, services, links, measurements and log lines are deleted. To add it \
                 again, run the installer with a new token.",
            ),
            Self::RemoveDockerHost(_) => {
                Some("Its containers leave the list. Nothing changes on the host.")
            }
            Self::RemoveConnection(_) => {
                Some("Its devices and containers leave the lists. Nothing changes on the server.")
            }
            Self::RemoveConsole(_) => {
                Some("Its saved address and password are removed from the Hub.")
            }
            Self::Guest(_, GuestAction::Stop) => {
                Some("Its power is cut at once. What it has not written to disk is lost.")
            }
            Self::Power(_, PowerAction::Restart) | Self::Guest(_, GuestAction::Restart) => {
                Some("Everything that runs on it stops until it is back.")
            }
            Self::Power(_, PowerAction::ShutDown) | Self::Guest(_, GuestAction::ShutDown) => {
                Some("Everything that runs on it stops.")
            }
            Self::DeleteGroup(_) => Some("Its devices stay."),
            Self::DeleteLink(_) => Some("Both devices stay."),
            Self::DeleteService(_) => Some("Nothing changes on the device."),
            Self::UpdateAgents { asset_ids, .. } if asset_ids.len() > 1 => Some(
                "First one device, then the others. It stops when one fails. Each device finishes \
                 its work first. Terminals and screens still open after 5 minutes are closed.",
            ),
            Self::UpdateAgents { .. } => Some(
                "The device finishes its work, then the agent restarts. Terminals and screens \
                 still open after 5 minutes are closed.",
            ),
            Self::SetUserEnabled(_, false) => {
                Some("They are signed out, cannot sign in, and their API keys stop working.")
            }
            _ => None,
        };
        let asks = self.is_danger()
            || matches!(
                self,
                Self::RunAction(_)
                    | Self::RunSchedule(_)
                    | Self::UpdateAgents { .. }
                    | Self::Guest(..)
            );
        let target = self.target();
        asks.then(|| Confirmation {
            title: match self {
                Self::RevokeDeviceAccess(_) => format!("Revoke access of {target}?"),
                Self::RemoveDevice(_) => format!("Remove {target}?"),
                _ => format!("{} {target}?", self.label()),
            },
            body,
        })
    }
}
