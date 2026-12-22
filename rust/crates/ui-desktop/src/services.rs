//! The boundary between the views and the network, so that tests can stand in for a Hub.

use std::sync::Arc;

use labtether_ui_state::forms::FormRequest;
use labtether_ui_state::{DeviceQuery, HubAction, LogLevelFilter, Page};
use tokio::sync::mpsc;

use crate::live::{HubUpdate, LiveHubConfig, LiveHubWorker};
use crate::live_docker::DockerCommand;
use crate::live_files::FileCommand;
use crate::live_incidents::IncidentCommand;
use crate::terminal::TerminalRequest;

/// What is on screen. The Hub is asked often for that, and seldom for the rest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Watch {
    pub page: Page,
    /// `None` while the log lines are paused.
    pub logs: Option<LogQuery>,
    /// The app shows a command for a new device and waits for it.
    pub adding_device: bool,
    /// The part of a device that is open.
    pub device: Option<DeviceQuery>,
}

/// Which log lines the Hub sends.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LogQuery {
    pub asset_id: Option<String>,
    pub level: LogLevelFilter,
}

pub trait PlatformServices: Send + Sync {
    /// Asks the Hub for everything again, now.
    fn request_refresh(&self);

    /// Sends a change to the Hub. The answer arrives as [`HubUpdate::ActionDone`].
    fn run(&self, action: HubAction);

    /// Sends what a person filled in. The answer arrives as [`HubUpdate::FormDone`] with the
    /// same `id`.
    fn submit(&self, id: u64, request: FormRequest);

    /// Says what is on screen now.
    fn watch(&self, watch: Watch);

    /// Asks for incidents or changes one. The answers arrive as [`HubUpdate::Incidents`]. A
    /// stand-in without incidents does nothing.
    fn incidents(&self, command: IncidentCommand) {
        let _ = command;
    }

    /// Opens a shell on a device. It ends with its tab, or when this connection ends.
    fn open_terminal(&self, _request: TerminalRequest) {}

    /// Asks for something on the Files page. The answers arrive as [`HubUpdate::Files`]. A
    /// stand-in without files does nothing.
    fn files(&self, command: FileCommand) {
        let _ = command;
    }

    /// Sends the code of a two-factor sign-in, after [`HubUpdate::CodeNeeded`].
    fn send_code(&self, _code: String) {}

    /// Asks for something on the Containers page. The answers arrive as [`HubUpdate::Docker`].
    /// A stand-in without Docker does nothing.
    fn docker(&self, command: DockerCommand) {
        let _ = command;
    }
}

/// Talks to a Hub over post-quantum HTTPS.
pub struct LivePlatformServices {
    worker: LiveHubWorker,
}

impl LivePlatformServices {
    pub fn start(
        config: LiveHubConfig,
    ) -> (
        Arc<dyn PlatformServices>,
        mpsc::UnboundedReceiver<HubUpdate>,
    ) {
        let (worker, updates) = LiveHubWorker::start(config);
        (Arc::new(Self { worker }), updates)
    }
}

impl PlatformServices for LivePlatformServices {
    fn request_refresh(&self) {
        self.worker.request_refresh();
    }

    fn run(&self, action: HubAction) {
        self.worker.run(action);
    }

    fn submit(&self, id: u64, request: FormRequest) {
        self.worker.submit(id, request);
    }

    fn watch(&self, watch: Watch) {
        self.worker.watch(watch);
    }

    fn incidents(&self, command: IncidentCommand) {
        self.worker.incidents(command);
    }

    fn open_terminal(&self, request: TerminalRequest) {
        self.worker.open_terminal(request);
    }

    fn files(&self, command: FileCommand) {
        self.worker.files(command);
    }

    fn send_code(&self, code: String) {
        self.worker.send_code(code);
    }

    fn docker(&self, command: DockerCommand) {
        self.worker.docker(command);
    }
}
