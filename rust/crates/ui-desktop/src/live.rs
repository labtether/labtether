//! The background thread that talks to the Hub. Everything slow happens here: reading the
//! certificates of the system, signing in, connecting, and working out what changed.

use std::fmt;
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use labtether_client_core::connections::ConnectionTest;
use labtether_client_core::docker_hosts::DockerHostTest;
use labtether_client_core::hub_records::{AlertRecord, NodeRecord, RunStep};
use labtether_client_core::people::{SignIn, SignedIn};
use labtether_client_core::{ClientError, HubClient, TransportFailure};
use labtether_pq_crypto::{native_root_cert_store, root_cert_store_from_pem};
use labtether_ui_state::forms::{FormAnswer, FormRequest};
use labtether_ui_state::{DeviceQuery, HubAction, HubFailure, PartData, validate_hub_url};
use rustls::RootCertStore;
use tokio::runtime::Builder as RuntimeBuilder;
use tokio::sync::{Notify, mpsc};
use tokio::time::timeout;

use crate::hub_lists::FullSyncSnapshot;
use crate::live_events::EventStream;
use crate::live_files::{FileCommand, FileUpdate};
use crate::live_sync::HubSync;
use crate::services::Watch;
use crate::terminal::TerminalRequest;

pub const DEFAULT_POLL_INTERVAL: Duration = Duration::from_secs(5);
const MIN_POLL_INTERVAL: Duration = Duration::from_millis(100);
pub(crate) const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

/// Everything needed to talk to one Hub.
#[derive(Clone, PartialEq, Eq)]
pub struct LiveHubConfig {
    pub hub_url: String,
    /// An API token, or the token of a person who signed in before.
    pub api_token: Option<String>,
    /// Signs in first. The token that comes back takes the place of `api_token`.
    pub sign_in: Option<SignIn>,
    /// Name of the person that `api_token` belongs to.
    pub username: Option<String>,
    pub ca_pem: Option<Vec<u8>>,
    pub strict_pq: bool,
    pub poll_interval: Duration,
}

impl Default for LiveHubConfig {
    fn default() -> Self {
        Self {
            hub_url: String::new(),
            api_token: None,
            sign_in: None,
            username: None,
            ca_pem: None,
            strict_pq: true,
            poll_interval: DEFAULT_POLL_INTERVAL,
        }
    }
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

pub(crate) enum HubCommand {
    Refresh,
    Run(HubAction),
    Submit(u64, FormRequest),
    Watch(Watch),
    OpenTerminal(TerminalRequest),
    Files(FileCommand),
}

/// What the Hub sent. Lists come only when something in them changed, so an app that nobody
/// touches has nothing to draw.
pub enum HubUpdate {
    /// The name and password were right. Comes before everything else.
    SignedIn(SignedIn),
    /// Devices and alerts, which come first. `None` for the one that did not change.
    Fleet {
        nodes: Option<Vec<NodeRecord>>,
        alerts: Option<Vec<AlertRecord>>,
    },
    /// Other lists.
    Lists(Box<FullSyncSnapshot>),
    /// The Hub answered and nothing is new.
    Unchanged,
    SyncFailed(HubFailure),
    /// The Hub answered a [`HubAction`]. When it worked, the lists that show the result came
    /// before this.
    ActionDone {
        action: HubAction,
        result: Result<ActionAnswer, HubFailure>,
    },
    /// The Hub answered the form with this ID.
    FormDone {
        id: u64,
        result: Result<FormAnswer, HubFailure>,
    },
    Files(FileUpdate),
    /// What the open part of a device holds.
    Device {
        query: DeviceQuery,
        result: Result<PartData, HubFailure>,
    },
}

/// What came back with an action that the Hub carried out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActionAnswer {
    Done,
    /// An action or a schedule ran, which does not mean that its steps worked.
    Run {
        status: String,
        steps: Vec<RunStep>,
    },
    /// A test event was sent to a webhook.
    Delivery {
        ok: bool,
        error: Option<String>,
    },
    HostTest(DockerHostTest),
    ConnectionTest(ConnectionTest),
    /// It takes longer than a request may. The Hub said what is still going on.
    StillRunning(String),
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
            .name("labtether-hub".to_owned())
            .spawn(move || run_worker(&config, cmd_rx, update_tx, &worker_shutdown));
        (Self { cmd_tx, shutdown }, update_rx)
    }

    pub(crate) fn request_refresh(&self) {
        self.send(HubCommand::Refresh);
    }

    pub(crate) fn run(&self, action: HubAction) {
        self.send(HubCommand::Run(action));
    }

    pub(crate) fn submit(&self, id: u64, request: FormRequest) {
        self.send(HubCommand::Submit(id, request));
    }

    pub(crate) fn watch(&self, watch: Watch) {
        self.send(HubCommand::Watch(watch));
    }

    pub(crate) fn open_terminal(&self, request: TerminalRequest) {
        self.send(HubCommand::OpenTerminal(request));
    }

    pub(crate) fn files(&self, command: FileCommand) {
        self.send(HubCommand::Files(command));
    }

    fn send(&self, command: HubCommand) {
        let _ = self.cmd_tx.send(command);
    }
}

impl Drop for LiveHubWorker {
    /// Tells the thread to end and does not wait for it: a host name lookup that hangs must not
    /// freeze the window.
    fn drop(&mut self) {
        self.shutdown.notify_one();
    }
}

fn run_worker(
    config: &LiveHubConfig,
    mut commands: mpsc::UnboundedReceiver<HubCommand>,
    updates: mpsc::UnboundedSender<HubUpdate>,
    shutdown: &Notify,
) {
    let runtime = match RuntimeBuilder::new_current_thread().enable_all().build() {
        Ok(runtime) => runtime,
        Err(_) => {
            let _ = updates.send(HubUpdate::SyncFailed(HubFailure::NoAnswer));
            return;
        }
    };
    runtime.block_on(async {
        let worker = async {
            if let Some((hub, watch)) = open_hub(config, &mut commands, &updates).await {
                let interval = config.poll_interval.max(MIN_POLL_INTERVAL);
                HubSync::new(hub, interval, updates, watch)
                    .run(&mut commands)
                    .await;
            }
        };
        tokio::select! {
            biased;
            () = shutdown.notified() => {}
            () = worker => {}
        }
    });
}

/// Signs in when needed. Tries again only when a person asks, because the same password or
/// certificate gives the same answer. `None` when the app has no use for the Hub any more.
async fn open_hub(
    config: &LiveHubConfig,
    commands: &mut mpsc::UnboundedReceiver<HubCommand>,
    updates: &mpsc::UnboundedSender<HubUpdate>,
) -> Option<(Hub, Option<Watch>)> {
    let mut watch = None;
    loop {
        let failure = match Hub::open(config).await {
            Ok((hub, signed_in)) => {
                if let Some(signed_in) = signed_in {
                    updates.send(HubUpdate::SignedIn(signed_in)).ok()?;
                }
                return Some((hub, watch));
            }
            Err(failure) => failure,
        };
        updates.send(HubUpdate::SyncFailed(failure.clone())).ok()?;
        loop {
            let answer = match commands.recv().await? {
                HubCommand::Refresh => break,
                HubCommand::Watch(now) => {
                    watch = Some(now);
                    continue;
                }
                HubCommand::OpenTerminal(request) => {
                    request.end(&failure.message(&config.hub_url));
                    continue;
                }
                HubCommand::Run(action) => HubUpdate::ActionDone {
                    action,
                    result: Err(failure.clone()),
                },
                HubCommand::Submit(id, _) => HubUpdate::FormDone {
                    id,
                    result: Err(failure.clone()),
                },
                HubCommand::Files(command) => match command.refused(failure.clone()) {
                    Some(answer) => HubUpdate::Files(answer),
                    None => continue,
                },
            };
            updates.send(answer).ok()?;
        }
    }
}

/// One Hub, and how to reach its event stream.
#[derive(Clone)]
pub(crate) struct Hub {
    pub client: HubClient,
    pub events: Option<EventStream>,
    strict_pq: bool,
}

impl Hub {
    pub(crate) async fn open(
        config: &LiveHubConfig,
    ) -> Result<(Self, Option<SignedIn>), HubFailure> {
        let url = validate_hub_url(&config.hub_url).map_err(|_| HubFailure::UnknownAnswer)?;
        let roots = match &config.ca_pem {
            Some(pem) => root_cert_store_from_pem(pem).map_err(|_| HubFailure::BadCertificate)?,
            None => native_root_cert_store().unwrap_or_else(|_| RootCertStore::empty()),
        };
        let mut token = config.api_token.clone();
        let client =
            HubClient::with_root_certs(&url, token.clone(), roots.clone(), config.strict_pq)
                .map_err(|_| HubFailure::BadCertificate)?;
        let mut hub = Self {
            client,
            events: None,
            strict_pq: config.strict_pq,
        };
        let mut signed_in = None;
        if let Some(who) = &config.sign_in {
            let answer = match timeout(REQUEST_TIMEOUT, hub.client.sign_in(who)).await {
                Ok(Ok(answer)) => answer,
                Ok(Err(ClientError::Unauthorized)) => return Err(HubFailure::WrongPassword),
                Ok(Err(error)) => return Err(hub.explain(&error).await),
                Err(_) => return Err(HubFailure::NoAnswer),
            };
            hub.client = hub.client.with_token(answer.token.clone());
            token = Some(answer.token.clone());
            signed_in = Some(answer);
        }
        hub.events = EventStream::new(&url, token.as_deref(), roots, config.strict_pq);
        Ok((hub, signed_in))
    }

    /// Why a request failed, in words for a person.
    pub(crate) async fn explain(&self, error: &ClientError) -> HubFailure {
        match error {
            ClientError::Unauthorized => HubFailure::TokenRefused,
            ClientError::HttpStatus { .. } => match error.hub_code().as_deref() {
                Some("group_changed") => HubFailure::GroupChanged,
                Some("changed") => HubFailure::RecordChanged,
                _ => match (error.hub_sentence(), error.hub_field()) {
                    (Some(why), Some(field)) => HubFailure::Refused { field, why },
                    (Some(why), None) => HubFailure::Said(why),
                    (None, _) => HubFailure::UnknownAnswer,
                },
            },
            ClientError::InvalidUrl(_) | ClientError::Decode(_) | ClientError::ResponseTooLarge => {
                HubFailure::UnknownAnswer
            }
            ClientError::Transport(_) => {
                let cause = timeout(REQUEST_TIMEOUT, self.client.diagnose()).await;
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
