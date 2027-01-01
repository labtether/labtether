//! What one click does with a container, a stack or an image, with the words that go with it.

use crate::confirmation::Confirmation;
use crate::hub_action::Target;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DockerVerb {
    UpdateContainer,
    RemoveContainer,
    RemoveImage,
    StartStack,
    StopStack,
    UpdateStack,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DockerAction {
    pub verb: DockerVerb,
    pub target: Target,
    /// The Docker host, or the device of a stack.
    pub place: Target,
}

impl DockerAction {
    pub const fn label(&self) -> &'static str {
        match self.verb {
            DockerVerb::UpdateContainer | DockerVerb::UpdateStack => "Update",
            DockerVerb::RemoveContainer | DockerVerb::RemoveImage => "Remove",
            DockerVerb::StartStack => "Start",
            DockerVerb::StopStack => "Stop",
        }
    }

    pub const fn busy_label(&self) -> &'static str {
        match self.verb {
            DockerVerb::UpdateContainer | DockerVerb::UpdateStack => "Updating",
            DockerVerb::RemoveContainer | DockerVerb::RemoveImage => "Removing",
            DockerVerb::StartStack => "Starting",
            DockerVerb::StopStack => "Stopping",
        }
    }

    pub const fn is_danger(&self) -> bool {
        matches!(
            self.verb,
            DockerVerb::RemoveContainer | DockerVerb::RemoveImage | DockerVerb::StopStack
        )
    }

    pub fn confirmation(&self) -> Option<Confirmation> {
        let body = match self.verb {
            DockerVerb::UpdateContainer => Some(
                "The newest image is fetched and the container is made again with the same \
                 settings. If it does not start, the old one comes back.",
            ),
            DockerVerb::RemoveContainer => Some("It is stopped first. Its volumes stay."),
            DockerVerb::UpdateStack => {
                Some("Newer images are fetched, and the containers that use them start again.")
            }
            DockerVerb::StopStack => Some("Its containers stop."),
            DockerVerb::RemoveImage => None,
            DockerVerb::StartStack => return None,
        };
        Some(Confirmation {
            title: format!("{} {}?", self.label(), self.target),
            body,
        })
    }

    pub fn done_message(&self) -> String {
        let target = &self.target;
        match self.verb {
            DockerVerb::UpdateContainer | DockerVerb::UpdateStack => format!("Updated {target}."),
            DockerVerb::RemoveContainer | DockerVerb::RemoveImage => format!("Removed {target}."),
            DockerVerb::StartStack => format!("Started {target}."),
            DockerVerb::StopStack => format!("Stopped {target}."),
        }
    }

    /// What the Hub asks for.
    pub const fn scope(&self) -> &'static str {
        match self.verb {
            DockerVerb::UpdateContainer | DockerVerb::UpdateStack => "docker-admin:write",
            _ => "docker:write",
        }
    }
}
