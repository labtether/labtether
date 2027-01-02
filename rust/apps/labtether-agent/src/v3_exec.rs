//! What a v3 Hub may run on this device: the fixed `sysop.*` requests in
//! [`crate::v3_actions`], and the commands that people write, which the settings of this device
//! allow or refuse ([`DeviceCommands`]). No command starts a shell; a terminal is a separate
//! kind of request, answered by [`HubActions::terminals`].

use std::sync::Arc;

use labtether_agent_capabilities::DeviceCommands;
use labtether_agent_core::remote_view::RemoteView;
use labtether_agent_core::v3_loop::{
    LogQueue, V3CommandExecutor, V3FileService, V3StackService, V3Terminals,
};
use labtether_agent_core::ws_transport::AgentCommandReply;
use labtether_agent_security::CommandStop;
use labtether_protocol::CommandRequestData;

use crate::v3_actions::HubActions;
use crate::v3_status::Recount;

/// Followed by a secret that the Hub takes once, and by who wants to see the screen.
const OPEN_SCREEN: &str = "sysop.remote_view.open:";
/// Afterwards fewer programs wait for an update.
const CHANGES_PACKAGES: [&str; 2] = ["sysop.packages.install", "sysop.packages.update"];

/// Gives each request of the Hub to what answers it.
pub struct HostCommandExecutor {
    commands: DeviceCommands,
    actions: HubActions,
    screen: Option<Arc<RemoteView>>,
    recount: Option<Recount>,
}

impl HostCommandExecutor {
    pub fn new(
        commands: DeviceCommands,
        actions: HubActions,
        screen: Option<Arc<RemoteView>>,
    ) -> Self {
        Self {
            commands,
            actions,
            screen,
            recount: None,
        }
    }

    pub fn with_recount(mut self, recount: Option<Recount>) -> Self {
        self.recount = recount;
        self
    }

    /// Commands run on a thread of their own, so this one may wait.
    fn open_screen(&self, request: &str) -> AgentCommandReply {
        let opened = match &self.screen {
            Some(screen) => tokio::runtime::Handle::current().block_on(screen.open(request)),
            None => Err("Remote View is not set up on this device.".to_owned()),
        };
        match opened {
            Ok(()) => AgentCommandReply {
                status: "ok".to_owned(),
                output: String::new(),
                exit_code: Some(0),
            },
            Err(reason) => AgentCommandReply {
                status: "failed".to_owned(),
                output: reason,
                exit_code: Some(1),
            },
        }
    }
}

impl V3CommandExecutor for HostCommandExecutor {
    fn execute(&self, command: CommandRequestData) -> AgentCommandReply {
        self.execute_until(command, &CommandStop::default())
    }

    fn execute_until(&self, command: CommandRequestData, stop: &CommandStop) -> AgentCommandReply {
        let raw = command.command.as_str();
        if let Some(request) = raw.strip_prefix(OPEN_SCREEN) {
            return self.open_screen(request);
        }
        if let Some(reply) = self.actions.run(raw) {
            if let Some(recount) = &self.recount
                && CHANGES_PACKAGES.iter().any(|it| raw.starts_with(it))
            {
                recount.packages();
            }
            return reply;
        }
        self.commands.run(raw, command.timeout, stop)
    }

    fn terminals(&self) -> Option<Arc<dyn V3Terminals>> {
        self.actions.terminals()
    }

    fn files(&self) -> Option<Arc<dyn V3FileService>> {
        self.actions.files()
    }

    fn stacks(&self) -> Option<Arc<dyn V3StackService>> {
        self.actions.stacks()
    }

    fn logs(&self) -> Option<Arc<LogQueue>> {
        self.actions.logs()
    }

    fn open_sessions(&self) -> usize {
        let shells = self.terminals().map_or(0, |shells| shells.open());
        let screens = self.screen.as_ref().map_or(0, |view| view.open_screens());
        shells + screens
    }
}
