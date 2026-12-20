//! Background Tokio polling worker bridging post-quantum HTTPS Hub API calls into GPUI.

use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use labtether_client_core::{AlertSummary, ClientError, HubClient, NodeSummary};
use labtether_pq_crypto::{native_root_cert_store, root_cert_store_from_pem};
use labtether_ui_state::validate_hub_url;
use rustls::RootCertStore;
use tokio::runtime::Builder as RuntimeBuilder;
use tokio::sync::{Notify, mpsc};
use tokio::time::MissedTickBehavior;

use crate::live_full::{FullSyncSnapshot, fetch_full_snapshot};

const MIN_POLL_INTERVAL: Duration = Duration::from_millis(100);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

/// Configuration for connecting [`crate::DesktopShell`] to a live Hub over post-quantum HTTPS.
#[derive(Debug, Clone)]
pub struct LiveHubConfig {
    pub hub_url: String,
    pub api_token: Option<String>,
    pub ca_pem: Option<Vec<u8>>,
    pub strict_pq: bool,
    pub poll_interval: Duration,
}

pub(crate) enum HubCommand {
    Refresh,
    AckAlert { asset_id: String },
    Shutdown,
}

pub(crate) enum HubUpdate {
    Synced {
        nodes: Vec<NodeSummary>,
        alerts: Vec<AlertSummary>,
        full: Box<FullSyncSnapshot>,
    },
    SyncFailed {
        message: String,
    },
    AlertAckFailed {
        asset_id: String,
        message: String,
    },
}

pub(crate) struct LiveHubWorker {
    cmd_tx: mpsc::UnboundedSender<HubCommand>,
    shutdown: Arc<Notify>,
    join_handle: Option<JoinHandle<()>>,
}

impl LiveHubWorker {
    pub(crate) fn start(
        config: LiveHubConfig,
    ) -> Result<(Self, mpsc::UnboundedReceiver<HubUpdate>), ClientError> {
        let client = build_client(&config)?;
        let poll_interval = config.poll_interval.max(MIN_POLL_INTERVAL);
        let runtime = RuntimeBuilder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|err| ClientError::Transport(format!("failed to start Hub runtime: {err}")))?;

        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let (update_tx, update_rx) = mpsc::unbounded_channel();
        let shutdown = Arc::new(Notify::new());
        let worker_shutdown = Arc::clone(&shutdown);

        let join_handle = thread::Builder::new()
            .name("labtether-hub-poll".to_owned())
            .spawn(move || {
                runtime.block_on(run_worker_loop(
                    client,
                    poll_interval,
                    cmd_rx,
                    update_tx,
                    worker_shutdown,
                ));
            })
            .map_err(|err| {
                ClientError::Transport(format!("failed to spawn Hub polling thread: {err}"))
            })?;

        Ok((
            Self {
                cmd_tx,
                shutdown,
                join_handle: Some(join_handle),
            },
            update_rx,
        ))
    }

    pub(crate) fn request_refresh(&self) {
        let _ = self.cmd_tx.send(HubCommand::Refresh);
    }

    pub(crate) fn acknowledge_alert(&self, asset_id: String) {
        let _ = self.cmd_tx.send(HubCommand::AckAlert { asset_id });
    }
}

impl Drop for LiveHubWorker {
    fn drop(&mut self) {
        let _ = self.cmd_tx.send(HubCommand::Shutdown);
        self.shutdown.notify_one();
        if let Some(handle) = self.join_handle.take() {
            let _ = handle.join();
        }
    }
}

fn build_client(config: &LiveHubConfig) -> Result<HubClient, ClientError> {
    let normalized_url = validate_hub_url(&config.hub_url).map_err(ClientError::InvalidUrl)?;
    let roots = match &config.ca_pem {
        Some(pem) => root_cert_store_from_pem(pem)
            .map_err(|err| ClientError::Transport(format!("invalid CA certificate: {err}")))?,
        None => native_root_cert_store().unwrap_or_else(|_| RootCertStore::empty()),
    };
    HubClient::with_root_certs(
        &normalized_url,
        config.api_token.clone(),
        roots,
        config.strict_pq,
    )
}

async fn run_worker_loop(
    client: HubClient,
    poll_interval: Duration,
    mut cmd_rx: mpsc::UnboundedReceiver<HubCommand>,
    update_tx: mpsc::UnboundedSender<HubUpdate>,
    shutdown: Arc<Notify>,
) {
    let worker = async {
        let mut ticker = tokio::time::interval(poll_interval);
        ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);

        loop {
            tokio::select! {
                biased;
                cmd = cmd_rx.recv() => {
                    match cmd {
                        Some(HubCommand::Shutdown) | None => break,
                        Some(HubCommand::Refresh) => {
                            sync_once(&client, &update_tx).await;
                            ticker.reset();
                        }
                        Some(HubCommand::AckAlert { asset_id }) => {
                            handle_ack(&client, &asset_id, &update_tx).await;
                        }
                    }
                }
                _ = ticker.tick() => {
                    sync_once(&client, &update_tx).await;
                }
            }
        }
    };

    tokio::select! {
        biased;
        _ = shutdown.notified() => {}
        _ = worker => {}
    }
}

async fn sync_once(client: &HubClient, update_tx: &mpsc::UnboundedSender<HubUpdate>) {
    let fetch = async {
        let nodes = client.list_nodes().await?;
        let alerts = client.list_alerts().await?;
        let full = fetch_full_snapshot(client).await;
        Ok::<_, ClientError>((nodes, alerts, full))
    };

    let update = match tokio::time::timeout(REQUEST_TIMEOUT, fetch).await {
        Ok(Ok((nodes, alerts, full))) => HubUpdate::Synced {
            nodes,
            alerts,
            full: Box::new(full),
        },
        Ok(Err(err)) => HubUpdate::SyncFailed {
            message: format_sync_error(&err),
        },
        Err(_) => HubUpdate::SyncFailed {
            message: "Hub request timed out".to_owned(),
        },
    };
    let _ = update_tx.send(update);
}

async fn handle_ack(
    client: &HubClient,
    asset_id: &str,
    update_tx: &mpsc::UnboundedSender<HubUpdate>,
) {
    match tokio::time::timeout(REQUEST_TIMEOUT, client.ack_alert(asset_id)).await {
        Ok(Ok(_)) => {
            sync_once(client, update_tx).await;
        }
        Ok(Err(err)) => {
            let _ = update_tx.send(HubUpdate::AlertAckFailed {
                asset_id: asset_id.to_owned(),
                message: format_ack_error(&err),
            });
        }
        Err(_) => {
            let _ = update_tx.send(HubUpdate::AlertAckFailed {
                asset_id: asset_id.to_owned(),
                message: "Alert acknowledgement timed out".to_owned(),
            });
        }
    }
}

fn format_sync_error(err: &ClientError) -> String {
    match err {
        ClientError::Unauthorized => "Hub authentication failed".to_owned(),
        ClientError::InvalidUrl(_) => "Hub URL is invalid".to_owned(),
        ClientError::ResponseTooLarge => "Hub response exceeded size limit".to_owned(),
        ClientError::Decode(_) => "Hub returned an unreadable response".to_owned(),
        ClientError::HttpStatus { .. } => "Hub rejected the status request".to_owned(),
        ClientError::Transport(_) => "Could not reach Hub".to_owned(),
    }
}

fn format_ack_error(err: &ClientError) -> String {
    match err {
        ClientError::Unauthorized => "Hub authentication failed".to_owned(),
        ClientError::InvalidUrl(_) => "Hub URL is invalid".to_owned(),
        ClientError::HttpStatus { status: 404, .. } => "Alert is no longer active".to_owned(),
        ClientError::HttpStatus { .. } => "Hub rejected the alert acknowledgement".to_owned(),
        ClientError::ResponseTooLarge | ClientError::Decode(_) => {
            "Hub returned an unreadable response".to_owned()
        }
        ClientError::Transport(_) => "Could not reach Hub".to_owned(),
    }
}
