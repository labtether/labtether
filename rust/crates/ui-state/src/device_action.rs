//! What a person can change on one device from its view, with the words that go with it.

use crate::confirmation::Confirmation;
use crate::hub_action::Target;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServiceVerb {
    Start,
    Stop,
    Restart,
}

impl ServiceVerb {
    /// The word in the address of the Hub.
    pub const fn word(self) -> &'static str {
        match self {
            Self::Start => "start",
            Self::Stop => "stop",
            Self::Restart => "restart",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeviceAction {
    StopProcess {
        device: Target,
        pid: i64,
        name: String,
        /// Ends it at once, without asking it.
        force: bool,
    },
    Service {
        device: Target,
        service: String,
        verb: ServiceVerb,
    },
    /// All packages when the list is empty.
    UpdatePackages {
        device: Target,
        packages: Vec<String>,
    },
}

impl DeviceAction {
    pub const fn label(&self) -> &'static str {
        match self {
            Self::StopProcess { force: true, .. } => "Force stop",
            Self::StopProcess { .. } => "Stop",
            Self::Service { verb, .. } => match verb {
                ServiceVerb::Start => "Start",
                ServiceVerb::Stop => "Stop",
                ServiceVerb::Restart => "Restart",
            },
            Self::UpdatePackages { packages, .. } if packages.is_empty() => "Update all",
            Self::UpdatePackages { .. } => "Update",
        }
    }

    pub const fn busy_label(&self) -> &'static str {
        match self {
            Self::Service { verb, .. } => match verb {
                ServiceVerb::Start => "Starting",
                ServiceVerb::Stop => "Stopping",
                ServiceVerb::Restart => "Restarting",
            },
            Self::StopProcess { .. } => "Stopping",
            Self::UpdatePackages { .. } => "Updating",
        }
    }

    pub const fn is_danger(&self) -> bool {
        match self {
            Self::StopProcess { .. } => true,
            Self::Service { verb, .. } => matches!(verb, ServiceVerb::Stop | ServiceVerb::Restart),
            Self::UpdatePackages { .. } => false,
        }
    }

    pub fn confirmation(&self) -> Option<Confirmation> {
        let device = self.device();
        let (title, body) = match self {
            Self::StopProcess { force, .. } => (
                format!("{} {} on {device}?", self.label(), self.subject()),
                force.then_some("It ends at once and cannot save its work."),
            ),
            Self::Service {
                verb: ServiceVerb::Start,
                ..
            } => return None,
            Self::Service { service, .. } => {
                (format!("{} {service} on {device}?", self.label()), None)
            }
            Self::UpdatePackages { .. } => (
                format!("Update {} on {device}?", self.subject()),
                Some("Services can restart during an update."),
            ),
        };
        Some(Confirmation { title, body })
    }

    pub fn done_message(&self) -> String {
        let done = match self {
            Self::StopProcess { .. } => "Stopped",
            Self::Service { verb, .. } => match verb {
                ServiceVerb::Start => "Started",
                ServiceVerb::Stop => "Stopped",
                ServiceVerb::Restart => "Restarted",
            },
            Self::UpdatePackages { .. } => "Updated",
        };
        format!("{done} {} on {}.", self.subject(), self.device())
    }

    pub fn failed_message(&self) -> String {
        let verb = match self {
            Self::StopProcess { .. } => "stop",
            Self::Service { verb, .. } => verb.word(),
            Self::UpdatePackages { .. } => "update",
        };
        format!("Could not {verb} {} on {}.", self.subject(), self.device())
    }

    /// The device took longer than the Hub waits.
    pub fn running_message(&self) -> String {
        format!("{} is still {}.", self.device(), self.busy_words())
    }

    fn busy_words(&self) -> String {
        format!("{} {}", self.busy_label().to_lowercase(), self.subject())
    }

    fn subject(&self) -> String {
        match self {
            Self::StopProcess { pid, name, .. } => format!("{name} (process {pid})"),
            Self::Service { service, .. } => service.clone(),
            Self::UpdatePackages { packages, .. } => match packages.as_slice() {
                [] => "all packages".to_owned(),
                [one] => one.clone(),
                many => format!("{} packages", many.len()),
            },
        }
    }

    pub const fn device(&self) -> &Target {
        match self {
            Self::StopProcess { device, .. }
            | Self::Service { device, .. }
            | Self::UpdatePackages { device, .. } => device,
        }
    }

    /// What the Hub asks for.
    pub const fn scope(&self) -> &'static str {
        match self {
            Self::StopProcess { .. } => "processes:write",
            Self::Service { .. } => "services:write",
            Self::UpdatePackages { .. } => "packages:write",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Risk: a stray click stops a program or starts an update, or the question does not say
    /// which program on which device.
    #[test]
    fn whatever_interrupts_a_device_asks_first_and_names_both() {
        let device = || Target::new("n1", "nas01");
        let stop = DeviceAction::StopProcess {
            device: device(),
            pid: 4242,
            name: "nginx".to_owned(),
            force: false,
        };
        let asked = stop.confirmation().unwrap();
        assert_eq!(asked.title, "Stop nginx (process 4242) on nas01?");
        let restart = DeviceAction::Service {
            device: device(),
            service: "nginx.service".to_owned(),
            verb: ServiceVerb::Restart,
        };
        let asked = restart.confirmation().unwrap();
        assert_eq!(asked.title, "Restart nginx.service on nas01?");
        let update = DeviceAction::UpdatePackages {
            device: device(),
            packages: Vec::new(),
        };
        let asked = update.confirmation().unwrap();
        assert_eq!(asked.title, "Update all packages on nas01?");
        assert_eq!(
            update.running_message(),
            "nas01 is still updating all packages."
        );
    }
}
