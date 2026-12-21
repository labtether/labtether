//! Transport-agnostic [`PlatformServices`] trait decoupling GPUI views and
//! [`crate::DesktopShell`] from direct `tokio`, `hyper`, and `rustls` calls.

use std::sync::Arc;

use labtether_client_core::ClientError;
use tokio::sync::mpsc;

use crate::live::{HubUpdate, LiveHubConfig, LiveHubWorker};
use crate::live_actions::LiveMutationRequest;

/// Platform transport boundary invoked by [`crate::DesktopShell`] to drive Hub syncs and actions.
pub trait PlatformServices: Send + Sync {
    /// Requests an immediate fleet/alert refresh from the Hub.
    fn request_refresh(&self);

    /// Dispatches an alert acknowledgement for `asset_id`.
    fn acknowledge_alert(&self, asset_id: String);

    /// Dispatches a UI mutation (action run, container lifecycle, or alert ack).
    fn dispatch_mutation(&self, mutation: LiveMutationRequest) {
        if let LiveMutationRequest::AckAlert { asset_id } = mutation {
            self.acknowledge_alert(asset_id);
        }
    }
}

/// Live post-quantum HTTPS implementation of [`PlatformServices`] backed by [`LiveHubWorker`].
pub struct LivePlatformServices {
    worker: LiveHubWorker,
}

impl LivePlatformServices {
    /// Starts the background post-quantum HTTPS polling worker and returns a trait handle
    /// paired with its update stream.
    pub fn start(
        config: LiveHubConfig,
    ) -> Result<
        (
            Arc<dyn PlatformServices>,
            mpsc::UnboundedReceiver<HubUpdate>,
        ),
        ClientError,
    > {
        let (worker, updates) = LiveHubWorker::start(config)?;
        Ok((Arc::new(Self { worker }), updates))
    }
}

impl PlatformServices for LivePlatformServices {
    fn request_refresh(&self) {
        self.worker.request_refresh();
    }

    fn acknowledge_alert(&self, asset_id: String) {
        self.worker.acknowledge_alert(asset_id);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use gpui::TestAppContext;
    use labtether_client_core::NodeSummary;
    use labtether_ui_state::{ConnectionState, DesktopState};
    use tokio::sync::mpsc;

    use super::PlatformServices;
    use crate::DesktopShell;
    use crate::live::HubUpdate;
    use crate::live_full::FullSyncSnapshot;

    #[derive(Default)]
    struct MockServices {
        refreshes: Mutex<usize>,
        acked: Mutex<Vec<String>>,
    }

    impl PlatformServices for MockServices {
        fn request_refresh(&self) {
            *self.refreshes.lock().unwrap() += 1;
        }

        fn acknowledge_alert(&self, asset_id: String) {
            self.acked.lock().unwrap().push(asset_id);
        }
    }

    /// Risk: tight coupling between `DesktopShell` and `tokio`/`rustls` breaks headless view
    /// testing and alternative transport implementations.
    #[gpui::test]
    fn desktop_shell_operates_through_platform_services_trait(cx: &mut TestAppContext) {
        let mock = Arc::new(MockServices::default());
        let services: Arc<dyn PlatformServices> = mock.clone();
        let (tx, rx) = mpsc::unbounded_channel();

        let (view, cx) = cx.add_window_view(|_window, cx| {
            DesktopShell::with_services(DesktopState::default(), services, rx, cx)
        });

        tx.send(HubUpdate::Synced {
            nodes: vec![NodeSummary {
                asset_id: "node-01".to_owned(),
                name: "nas01".to_owned(),
                status: "online".to_owned(),
                platform: "linux".to_owned(),
                capabilities: vec!["terminal".to_owned()],
                last_seen_unix: 1_700_000_000,
            }],
            alerts: Vec::new(),
            full: Box::new(FullSyncSnapshot::default()),
        })
        .expect("send mock sync update");
        cx.run_until_parked();

        view.update(cx, |shell, cx| {
            assert_eq!(shell.state().connection, ConnectionState::Connected);
            assert_eq!(shell.state().nodes.len(), 1);
            shell.request_reconnect(cx);
        });
        assert_eq!(*mock.refreshes.lock().unwrap(), 1);
    }
}
