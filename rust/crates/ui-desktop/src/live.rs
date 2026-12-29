//! The background work that talks to the Hub. Everything slow happens here: reading the
//! certificates of the system, signing in, connecting, and working out what changed.

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use labtether_client_core::connections::ConnectionTest;
use labtether_client_core::consoles::ConsoleTest;
use labtether_client_core::docker_hosts::DockerHostTest;
use labtether_client_core::hub_records::{AlertRecord, NodeRecord, RunStep};
use labtether_client_core::people::SignedIn;
use labtether_client_core::{ClientError, HubClient, TransportFailure};
#[cfg(not(target_family = "wasm"))]
use labtether_pq_crypto::{native_root_cert_store, root_cert_store_from_pem};
use labtether_ui_state::forms::{FormAnswer, FormRequest};
use labtether_ui_state::{
    DeviceQuery, HubAction, HubFailure, PartData, ToastLevel, validate_hub_url,
};
#[cfg(not(target_family = "wasm"))]
use rustls::RootCertStore;
use tokio::sync::{Notify, mpsc};

use crate::hub_lists::FullSyncSnapshot;
use crate::live_docker::{DockerCommand, DockerUpdate};
use crate::live_events::EventStream;
use crate::live_files::{FileCommand, FileUpdate};
use crate::live_incidents::{IncidentCommand, IncidentUpdate};
use crate::live_sign_in::{SignInWith, Talk, sign_in};
use crate::live_sync::HubSync;
use crate::services::Watch;
use crate::tasks::{self, time::timeout};
use crate::terminal::TerminalRequest;
#[cfg(target_family = "wasm")]
use crate::web::reach;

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
    pub sign_in: Option<SignInWith>,
    /// Name of the person that `api_token` belongs to.
    pub username: Option<String>,
    /// That person signs in with single sign-on.
    pub single_sign_on: bool,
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
            single_sign_on: false,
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
    Incidents(IncidentCommand),
    OpenTerminal(TerminalRequest),
    Files(FileCommand),
    /// The code for [`HubUpdate::CodeNeeded`].
    Code(String),
    Docker(DockerCommand),
}

/// What the Hub sent. Lists come only when something in them changed, so an app that nobody
/// touches has nothing to draw.
pub enum HubUpdate {
    /// The password was right, and the account has two-factor sign-in.
    CodeNeeded,
    /// Another code can be sent.
    CodeRefused(HubFailure),
    /// The person signs in on this page of the provider.
    OpenBrowser(String),
    /// The sign-in worked. Comes before everything about devices.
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
    Docker(DockerUpdate),
    Incidents(IncidentUpdate),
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
    ConsoleTest(ConsoleTest),
    /// It takes longer than a request may. The Hub said what is still going on.
    StillRunning(String),
    /// The Hub said it in its own words.
    Told(ToastLevel, String),
}

pub(crate) struct LiveHubWorker {
    cmd_tx: mpsc::UnboundedSender<HubCommand>,
    shutdown: Arc<Notify>,
}

impl LiveHubWorker {
    /// Returns at once. The work beside the window reads the certificates and connects.
    pub(crate) fn start(config: LiveHubConfig) -> (Self, mpsc::UnboundedReceiver<HubUpdate>) {
        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let (update_tx, update_rx) = mpsc::unbounded_channel();
        let shutdown = Arc::new(Notify::new());
        let worker_shutdown = Arc::clone(&shutdown);
        let no_answer = update_tx.clone();
        tasks::start(
            "labtether-hub",
            move || async move { run_worker(&config, cmd_rx, update_tx, &worker_shutdown).await },
            move || {
                let _ = no_answer.send(HubUpdate::SyncFailed(HubFailure::NoAnswer));
            },
        );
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

    pub(crate) fn incidents(&self, command: IncidentCommand) {
        self.send(HubCommand::Incidents(command));
    }

    pub(crate) fn open_terminal(&self, request: TerminalRequest) {
        self.send(HubCommand::OpenTerminal(request));
    }

    pub(crate) fn files(&self, command: FileCommand) {
        self.send(HubCommand::Files(command));
    }

    pub(crate) fn send_code(&self, code: String) {
        self.send(HubCommand::Code(code));
    }

    pub(crate) fn docker(&self, command: DockerCommand) {
        self.send(HubCommand::Docker(command));
    }

    fn send(&self, command: HubCommand) {
        let _ = self.cmd_tx.send(command);
    }
}

impl Drop for LiveHubWorker {
    /// Tells the work to end and does not wait for it: a host name lookup that hangs must not
    /// freeze the window.
    fn drop(&mut self) {
        self.shutdown.notify_one();
    }
}

async fn run_worker(
    config: &LiveHubConfig,
    mut commands: mpsc::UnboundedReceiver<HubCommand>,
    updates: mpsc::UnboundedSender<HubUpdate>,
    shutdown: &Notify,
) {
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
        let mut talk = Talk {
            commands,
            updates,
            watch: &mut watch,
        };
        let failure = match Hub::open(config, &mut talk).await {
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
                HubCommand::Code(_) => continue,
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
                HubCommand::Docker(command) => match command.refused(failure.clone()) {
                    Some(answer) => HubUpdate::Docker(answer),
                    None => continue,
                },
                HubCommand::Incidents(command) => match command.refused(failure.clone()) {
                    Some(answer) => HubUpdate::Incidents(answer),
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
    /// The Hub with the access that the app has already. Nothing is sent, and nobody signs in.
    pub(crate) fn known(config: &LiveHubConfig) -> Result<Self, HubFailure> {
        let url = validate_hub_url(&config.hub_url).map_err(|_| HubFailure::UnknownAnswer)?;
        let (client, trust) = reach(config, &url)?;
        let token = config.api_token.as_deref();
        let events = EventStream::new(&url, token, trust, config.strict_pq);
        Ok(Self {
            client,
            events,
            strict_pq: config.strict_pq,
        })
    }

    async fn open(
        config: &LiveHubConfig,
        talk: &mut Talk<'_>,
    ) -> Result<(Self, Option<SignedIn>), HubFailure> {
        let mut hub = Self::known(config)?;
        let Some(with) = &config.sign_in else {
            return Ok((hub, None));
        };
        let who = sign_in(&hub, with, talk).await?;
        let mut config = config.clone();
        config.continue_as(who.clone());
        hub.client = hub.client.with_token(who.token.clone());
        hub.events = Self::known(&config)?.events;
        Ok((hub, Some(who)))
    }

    /// Why a request failed, in words for a person.
    pub(crate) async fn explain(&self, error: &ClientError) -> HubFailure {
        match error {
            ClientError::Unauthorized => HubFailure::TokenRefused,
            ClientError::HttpStatus { .. } => match error.hub_code().as_deref() {
                Some("group_changed") => HubFailure::GroupChanged,
                Some("changed") => HubFailure::RecordChanged,
                Some("incident_changed") => HubFailure::IncidentChanged,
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

/// The client for the Hub at `url`, and the certificates that it trusts.
#[cfg(not(target_family = "wasm"))]
fn reach(config: &LiveHubConfig, url: &str) -> Result<(HubClient, RootCertStore), HubFailure> {
    let roots = match &config.ca_pem {
        Some(pem) => root_cert_store_from_pem(pem).map_err(|_| HubFailure::BadCertificate)?,
        None => native_root_cert_store().unwrap_or_else(|_| RootCertStore::empty()),
    };
    let token = config.api_token.clone();
    let client = HubClient::with_root_certs(url, token, roots.clone(), config.strict_pq)
        .map_err(|_| HubFailure::BadCertificate)?;
    Ok((client, roots))
}
