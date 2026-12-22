//! The background thread that talks to the Hub. Everything slow happens here: reading the
//! certificates of the system, connecting, and working out what changed.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use labtether_client_core::{AlertSummary, ClientError, HubClient, NodeSummary, TransportFailure};
use labtether_pq_crypto::{native_root_cert_store, root_cert_store_from_pem};
use labtether_ui_state::{HubAction, HubFailure, sort_devices, validate_hub_url};
use rustls::RootCertStore;
use tokio::runtime::Builder as RuntimeBuilder;
use tokio::sync::{Notify, mpsc};
use tokio::time::MissedTickBehavior;

use crate::hub_calls;
use crate::hub_sync::{FullSyncSnapshot, fetch_full_snapshot};

pub const DEFAULT_POLL_INTERVAL: Duration = Duration::from_secs(5);
const MIN_POLL_INTERVAL: Duration = Duration::from_millis(100);
/// Longest time that a page may show the same "2 min ago".
const REDRAW_INTERVAL: Duration = Duration::from_secs(60);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

/// Everything needed to talk to one Hub.
#[derive(Clone, PartialEq, Eq)]
pub struct LiveHubConfig {
    pub hub_url: String,
    pub api_token: Option<String>,
    pub ca_pem: Option<Vec<u8>>,
    pub strict_pq: bool,
    pub poll_interval: Duration,
}

impl fmt::Debug for LiveHubConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LiveHubConfig")
            .field("hub_url", &self.hub_url)
            .field("has_token", &self.api_token.is_some())
            .field("strict_pq", &self.strict_pq)
            .finish_non_exhaustive()
    }
}

enum HubCommand {
    Refresh,
    Run(HubAction),
}

/// What the Hub sent. Lists come only when something in them changed, so an app that nobody
/// touches has nothing to draw.
pub enum HubUpdate {
    /// Devices and alerts, which come first.
    Fleet {
        nodes: Vec<NodeSummary>,
        alerts: Vec<AlertSummary>,
    },
    /// All other lists.
    Lists(Box<FullSyncSnapshot>),
    /// The Hub answered and nothing is new.
    Unchanged,
    SyncFailed(HubFailure),
    /// The Hub answered a [`HubAction`]. When it worked, the lists that show the result came
    /// before this.
    ActionDone {
        action: HubAction,
        result: Result<(), HubFailure>,
    },
}

pub(crate) struct LiveHubWorker {
    cmd_tx: mpsc::UnboundedSender<HubCommand>,
    shutdown: Arc<Notify>,
}

impl LiveHubWorker {
    /// Returns at once. The thread reads the certificates and connects.
    pub(crate) fn start(config: LiveHubConfig) -> (Self, mpsc::UnboundedReceiver<HubUpdate>) {
        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let (update_tx, update_rx) = mpsc::unbounded_channel();
        let shutdown = Arc::new(Notify::new());
        let worker_shutdown = Arc::clone(&shutdown);
        // Without a thread the channel closes, and the pages stay on "Connecting".
        let _ = thread::Builder::new()
            .name("labtether-hub-poll".to_owned())
            .spawn(move || run_worker(&config, cmd_rx, update_tx, worker_shutdown));
        (Self { cmd_tx, shutdown }, update_rx)
    }

    pub(crate) fn request_refresh(&self) {
        let _ = self.cmd_tx.send(HubCommand::Refresh);
    }

    pub(crate) fn run(&self, action: HubAction) {
        let _ = self.cmd_tx.send(HubCommand::Run(action));
    }
}

impl Drop for LiveHubWorker {
    /// Tells the thread to end and does not wait for it: a host name lookup that hangs must not
    /// freeze the window.
    fn drop(&mut self) {
        self.shutdown.notify_one();
    }
}

fn build_client(config: &LiveHubConfig) -> Result<HubClient, HubFailure> {
    let url = validate_hub_url(&config.hub_url).map_err(|_| HubFailure::UnknownAnswer)?;
    let roots = match &config.ca_pem {
        Some(pem) => root_cert_store_from_pem(pem).map_err(|_| HubFailure::BadCertificate)?,
        None => native_root_cert_store().unwrap_or_else(|_| RootCertStore::empty()),
    };
    HubClient::with_root_certs(&url, config.api_token.clone(), roots, config.strict_pq)
        .map_err(|_| HubFailure::BadCertificate)
}

fn run_worker(
    config: &LiveHubConfig,
    mut cmd_rx: mpsc::UnboundedReceiver<HubCommand>,
    update_tx: mpsc::UnboundedSender<HubUpdate>,
    shutdown: Arc<Notify>,
) {
    let runtime = match RuntimeBuilder::new_current_thread().enable_all().build() {
        Ok(runtime) => runtime,
        Err(_) => {
            let _ = update_tx.send(HubUpdate::SyncFailed(HubFailure::NoAnswer));
            return;
        }
    };
    runtime.block_on(async {
        let worker = async {
            match build_client(config) {
                Ok(client) => {
                    let mut hub = Hub {
                        client,
                        strict_pq: config.strict_pq,
                        updates: update_tx,
                        sent: None,
                    };
                    hub.run_loop(config.poll_interval.max(MIN_POLL_INTERVAL), &mut cmd_rx)
                        .await;
                }
                // Asking again cannot help until a person changes the connection.
                Err(failure) => {
                    let mut answer = Some(HubUpdate::SyncFailed(failure));
                    while let Some(update) = answer.take() {
                        if update_tx.send(update).is_err() {
                            break;
                        }
                        answer = cmd_rx.recv().await.map(|command| match command {
                            HubCommand::Refresh => HubUpdate::SyncFailed(failure),
                            HubCommand::Run(action) => HubUpdate::ActionDone {
                                action,
                                result: Err(failure),
                            },
                        });
                    }
                }
            }
        };
        tokio::select! {
            biased;
            () = shutdown.notified() => {}
            () = worker => {}
        }
    });
}

/// What the pages already have.
struct Sent {
    nodes: Vec<NodeSummary>,
    alerts: Vec<AlertSummary>,
    lists: FullSyncSnapshot,
    at: Instant,
}

struct Hub {
    client: HubClient,
    strict_pq: bool,
    updates: mpsc::UnboundedSender<HubUpdate>,
    sent: Option<Sent>,
}

impl Hub {
    async fn run_loop(
        &mut self,
        poll_interval: Duration,
        cmd_rx: &mut mpsc::UnboundedReceiver<HubCommand>,
    ) {
        let mut ticker = tokio::time::interval(poll_interval);
        ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);
        while !self.updates.is_closed() {
            tokio::select! {
                biased;
                cmd = cmd_rx.recv() => match cmd {
                    None => break,
                    Some(HubCommand::Refresh) => {
                        ticker.reset();
                        self.sync().await;
                    }
                    Some(HubCommand::Run(action)) => self.run(action).await,
                },
                _ = ticker.tick() => self.sync().await,
            }
        }
    }

    fn send(&self, update: HubUpdate) {
        let _ = self.updates.send(update);
    }

    /// Asks for all lists at once. Devices and alerts go to the pages as soon as they are here.
    async fn sync(&mut self) {
        let sent = self.sent.take();
        let client = &self.client;
        let fleet = async {
            let fetch = async { tokio::try_join!(client.list_nodes(), client.list_alerts()) };
            let (mut nodes, alerts) = match tokio::time::timeout(REQUEST_TIMEOUT, fetch).await {
                Ok(Ok(fleet)) => fleet,
                Ok(Err(err)) => return Err(Some(err)),
                Err(_) => return Err(None),
            };
            sort_devices(&mut nodes);
            let known = sent
                .as_ref()
                .is_some_and(|sent| sent.nodes == nodes && sent.alerts == alerts);
            if !known {
                self.send(HubUpdate::Fleet {
                    nodes: nodes.clone(),
                    alerts: alerts.clone(),
                });
            }
            Ok((nodes, alerts, !known))
        };
        // No use in the other lists when the Hub does not even name its devices.
        let lists = async { Ok(fetch_full_snapshot(client, REQUEST_TIMEOUT).await) };
        let ((nodes, alerts, fleet_is_new), lists) = match tokio::try_join!(fleet, lists) {
            Ok(answers) => answers,
            Err(error) => {
                let failure = match &error {
                    Some(error) => self.explain(error).await,
                    None => HubFailure::NoAnswer,
                };
                // Compare with these lists again when the Hub is back.
                self.sent = sent;
                self.send(HubUpdate::SyncFailed(failure));
                return;
            }
        };
        // The pages write times such as "2 min ago" and open maintenance windows, so they get
        // the lists again once in a while.
        let is_new = !sent.as_ref().is_some_and(|sent| {
            sent.lists == lists
                && same_names(&sent.nodes, &nodes)
                && sent.at.elapsed() < REDRAW_INTERVAL
        });
        let at = match sent {
            Some(sent) if !is_new => sent.at,
            _ => Instant::now(),
        };
        if is_new {
            self.send(HubUpdate::Lists(Box::new(lists.clone())));
        } else if !fleet_is_new {
            self.send(HubUpdate::Unchanged);
        }
        self.sent = Some(Sent {
            nodes,
            alerts,
            lists,
            at,
        });
    }

    async fn run(&mut self, action: HubAction) {
        let call = tokio::time::timeout(REQUEST_TIMEOUT, hub_calls::send(&self.client, &action));
        match call.await {
            Ok(Ok(())) => {
                self.sync().await;
                let result = Ok(());
                self.send(HubUpdate::ActionDone { action, result });
            }
            failed => {
                let failure = match failed {
                    Ok(Err(err)) => self.explain(&err).await,
                    _ => HubFailure::NoAnswer,
                };
                let result = Err(failure);
                self.send(HubUpdate::ActionDone { action, result });
                self.sync().await;
            }
        }
    }

    async fn explain(&self, error: &ClientError) -> HubFailure {
        match error {
            ClientError::Unauthorized => HubFailure::TokenRefused,
            ClientError::HttpStatus { .. } => HubFailure::Refused,
            ClientError::InvalidUrl(_) | ClientError::Decode(_) | ClientError::ResponseTooLarge => {
                HubFailure::UnknownAnswer
            }
            ClientError::Transport(_) => {
                let cause = tokio::time::timeout(REQUEST_TIMEOUT, self.client.diagnose()).await;
                match cause.ok().flatten() {
                    Some(TransportFailure::UntrustedCertificate) => {
                        HubFailure::UntrustedCertificate
                    }
                    Some(TransportFailure::NoSharedKeyExchange) if self.strict_pq => {
                        HubFailure::NoPostQuantumTls
                    }
                    Some(TransportFailure::NoSharedKeyExchange | TransportFailure::NotTls) => {
                        HubFailure::UnknownAnswer
                    }
                    Some(TransportFailure::NoAnswer) | None => HubFailure::NoAnswer,
                }
            }
        }
    }
}

/// Other lists name devices, so a new name counts as a change of those lists.
fn same_names(old: &[NodeSummary], new: &[NodeSummary]) -> bool {
    let names = |nodes: &[NodeSummary]| -> BTreeMap<String, String> {
        nodes
            .iter()
            .map(|node| (node.asset_id.clone(), node.name.clone()))
            .collect()
    };
    old == new || names(old) == names(new)
}
