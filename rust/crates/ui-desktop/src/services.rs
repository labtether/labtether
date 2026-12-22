//! The boundary between the views and the network, so that tests can stand in for a Hub.

use std::sync::Arc;

use labtether_ui_state::HubAction;
use tokio::sync::mpsc;

use crate::live::{HubUpdate, LiveHubConfig, LiveHubWorker};

pub trait PlatformServices: Send + Sync {
    /// Asks the Hub for everything again, now.
    fn request_refresh(&self);

    /// Sends a change to the Hub. The answer arrives as [`HubUpdate::ActionDone`].
    fn run(&self, action: HubAction);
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
}
