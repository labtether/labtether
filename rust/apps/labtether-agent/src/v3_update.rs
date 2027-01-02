//! Updates of this agent: asked for by the Hub or typed by a person on the device. The rules
//! and the steps are in `labtether-agent-update`.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::Duration;

use labtether_agent_config::Environment;
use labtether_agent_core::v3_loop::{
    LogQueue, V3CommandExecutor, V3FileService, V3HeartbeatProvider, V3LinkEvent, V3StackService,
    V3Terminals,
};
use labtether_agent_core::ws_transport::{AgentCommandReply, WsTransportConfig};
use labtether_agent_security::CommandStop;
use labtether_agent_update::trial::{self, Start, Watch};
use labtether_agent_update::{
    Layout, Mode, Outcome, SERVICE_VARIABLE, Service, Standing, Wanted, abandon, fetch,
};
use labtether_protocol::{CommandRequestData, HeartbeatData};
use labtether_release_trust::TrustedKeys;
use serde_json::json;
use tokio::sync::Notify;
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

use crate::{v3_mode, v3_setup};

mod by_hand;
mod quiet;

pub use by_hand::run as run_by_hand;
use quiet::{RESTARTS, Waits};

const COMMAND: &str = "sysop.agent.update";
/// The word that lets the Hub offer an update for this device.
const CAPABILITY: &str = "agent_update";
const STANDING_KEY: &str = "agent_update";
const LAST_KEY: &str = "agent_update_last";
const WAITS_KEY: &str = "agent_update_waits";
const WAIT_VARIABLE: &str = "LABTETHER_UPDATE_WAIT_SECS";
const DEFAULT_WAIT_SECS: u64 = 120;
/// Long enough for the answer to reach the Hub.
const BEFORE_RESTART: Duration = Duration::from_secs(1);
const MAX_WORD_BYTES: usize = 80;

/// How long a new agent has to connect.
fn trial_limit(env: &Environment) -> Duration {
    let seconds = env.get(WAIT_VARIABLE).and_then(|raw| raw.parse().ok());
    Duration::from_secs(seconds.unwrap_or(DEFAULT_WAIT_SECS).clamp(10, 900))
}

/// What the service runs before each start of the agent: `previous start-guard`.
pub fn is_start_guard(args: &[String]) -> bool {
    matches!(args, [only] if only == "start-guard")
}

struct Shared {
    standing: Standing,
    layout: Result<Layout, String>,
    version: String,
    env: Environment,
    last: Mutex<Option<Outcome>>,
    /// Commands and Compose runs of the Hub that are being carried out now.
    working: AtomicUsize,
    updating: AtomicBool,
    waits: Mutex<Option<Waits>>,
    /// The system stops the agent.
    stopping: AtomicBool,
    /// An update is ready, and the agent stops for it.
    restarting: AtomicBool,
    restart: Notify,
}

/// The updates of the running agent.
#[derive(Clone)]
pub struct AgentUpdates {
    shared: Arc<Shared>,
    trial: Option<Watch>,
}

impl AgentUpdates {
    /// Called before anything else that can fail or hang, so that a new agent that does not
    /// work is noticed.
    pub fn begin(env: &Environment, version: &str) -> Self {
        let layout = Layout::of_running_program();
        let service = Service::from_marker(env.get(SERVICE_VARIABLE));
        let mode = Mode::from_settings(|key| env.get(key));
        let program = layout
            .as_ref()
            .map(Layout::program)
            .unwrap_or(std::path::Path::new(""));
        let keys = TrustedKeys::built_in();
        let standing = Standing::of_this_agent(mode, service, program, keys.as_ref());
        let shared = Arc::new(Shared {
            standing,
            version: version.to_owned(),
            env: env.clone(),
            last: Mutex::new(None),
            working: AtomicUsize::new(0),
            updating: AtomicBool::new(false),
            waits: Mutex::new(None),
            stopping: AtomicBool::new(false),
            restarting: AtomicBool::new(false),
            restart: Notify::new(),
            layout,
        });
        let start = shared.layout.as_ref().ok().map(trial::look);
        let trial = match (start, &shared.layout) {
            (Some(Start::OnTrial(record)), Ok(layout)) => {
                let told = Arc::clone(&shared);
                let (layout, limit) = (layout.clone(), trial_limit(env));
                Some(Watch::start(layout, *record, limit, move |outcome| {
                    log::info!("updated from {} to {}", outcome.from, outcome.to);
                    told.set_last(Some(outcome));
                }))
            }
            (Some(Start::Settled(last)), _) => {
                shared.set_last(last);
                None
            }
            _ => None,
        };
        Self { shared, trial }
    }

    /// Words for the list of what this device can do.
    pub fn capabilities(&self) -> Option<String> {
        matches!(self.shared.standing, Standing::Ready(..)).then(|| CAPABILITY.to_owned())
    }

    /// Whether nobody has to ask for an update.
    pub fn updates_itself(&self) -> bool {
        matches!(self.shared.standing, Standing::Ready(Mode::On, _))
    }

    /// Passes the changes of the connection on, and follows them while a new agent is on trial.
    pub fn follow(
        &self,
        mut events: UnboundedReceiver<V3LinkEvent>,
    ) -> UnboundedReceiver<V3LinkEvent> {
        let Some(trial) = self.trial.clone() else {
            return events;
        };
        let (told, next) = unbounded_channel();
        tokio::spawn(async move {
            while let Some(event) = events.recv().await {
                match &event {
                    V3LinkEvent::Connected => trial.connected(),
                    V3LinkEvent::Disconnected => trial.disconnected(None),
                    V3LinkEvent::Failed(message) | V3LinkEvent::Refused { message, .. } => {
                        trial.disconnected(Some(message.clone()));
                    }
                }
                let _ = told.send(event);
            }
        });
        next
    }

    pub fn heartbeat(&self, inner: impl V3HeartbeatProvider) -> impl V3HeartbeatProvider {
        Heartbeat {
            inner,
            shared: Arc::clone(&self.shared),
        }
    }

    pub fn commands(&self, inner: impl V3CommandExecutor) -> impl V3CommandExecutor {
        Commands {
            inner,
            shared: Arc::clone(&self.shared),
        }
    }

    /// The system stops the agent. An update that waited for a quiet moment waits no longer:
    /// the service starts the new agent the next time.
    pub fn stop_waiting(&self) {
        self.shared.stopping.store(true, Ordering::SeqCst);
    }

    /// Ends when the agent has to stop for its update.
    pub async fn restart_wanted(&self) {
        self.shared.restart.notified().await;
    }
}

impl Shared {
    fn set_last(&self, last: Option<Outcome>) {
        *self.last.lock().unwrap_or_else(PoisonError::into_inner) = last;
    }

    fn set_waits(&self, waits: Option<Waits>) {
        let mut now = self.waits.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(waits) = waits.filter(|_| *now != waits) {
            log::info!("the update waits for the end of open {}", waits.word());
        }
        *now = waits;
    }

    fn update(
        self: &Arc<Self>,
        argument: &str,
        device: &impl V3CommandExecutor,
    ) -> Result<Ready, String> {
        if self.updating.swap(true, Ordering::SeqCst) {
            return Err("An update of this agent is already running.".to_owned());
        }
        let ready = self.prepare(argument, device);
        if ready.is_err() {
            self.updating.store(false, Ordering::SeqCst);
        }
        ready
    }

    /// Downloads and checks the update, waits for a quiet moment, and then stops the agent.
    fn prepare(
        self: &Arc<Self>,
        argument: &str,
        device: &impl V3CommandExecutor,
    ) -> Result<Ready, String> {
        let request = Request::parse(argument).ok_or("The Hub's request is not readable.")?;
        if let Some(refusal) = self.standing.refusal(request.automatic) {
            return Err(refusal.to_owned());
        }
        let layout = self.layout.as_ref().map_err(Clone::clone)?;
        log::info!(
            "the Hub asked for an update to {}",
            request.wanted.version()
        );
        let version = fetch_and_stage(&self.env, &self.version, layout, &request.wanted.0)?;
        let closed = self
            .wait_until_quiet(device)
            .inspect_err(|_| abandon(layout))?;
        let stopping = Arc::clone(self);
        thread::spawn(move || {
            thread::sleep(BEFORE_RESTART);
            log::info!("stopping for the update");
            stopping.restart.notify_one();
        });
        Ok(Ready { version, closed })
    }
}

/// An update for which the agent restarts now.
struct Ready {
    version: String,
    /// Terminals and screens that were still open.
    closed: usize,
}

/// A new connection with the access that this device has now: it can have changed since the
/// agent started.
fn hub_connection(env: &Environment) -> Result<WsTransportConfig, String> {
    let config = v3_mode::v3_config_from(env, &crate::hostname(), crate::VERSION)?
        .ok_or("This device is not connected to a v3 Hub.")?;
    Ok(WsTransportConfig {
        agent_token: config.access.secret().to_owned(),
        ..config.transport
    })
}

/// Runs on a thread that may wait. Returns the version that is ready.
fn fetch_and_stage(
    env: &Environment,
    running: &str,
    layout: &Layout,
    wanted: &Wanted,
) -> Result<String, String> {
    let keys = TrustedKeys::built_in().map_err(|err| err.to_string())?;
    let hub = hub_connection(env)?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|err| format!("The update did not start: {err}."))?;
    runtime.block_on(async {
        let offer = fetch::offer(&hub, &keys, running, wanted).await?;
        fetch::download_and_stage(&hub, layout, &offer, running, &wanted.attempt).await?;
        Ok(offer.version)
    })
}

/// `<version>:<attempt>` with `:auto` when nobody pressed a button.
#[derive(Debug, PartialEq, Eq)]
struct Request {
    wanted: HubWanted,
    automatic: bool,
}

#[derive(Debug, PartialEq, Eq)]
struct HubWanted(Wanted);

impl HubWanted {
    fn version(&self) -> &str {
        self.0.version.as_deref().unwrap_or_default()
    }
}

impl Request {
    fn parse(argument: &str) -> Option<Self> {
        let is_word = |word: &str| {
            !word.is_empty()
                && word.len() <= MAX_WORD_BYTES
                && word
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'+'))
        };
        let mut words = argument.split(':');
        let version = words.next().filter(|word| is_word(word))?;
        let attempt = words.next().filter(|word| is_word(word))?;
        let automatic = match (words.next(), words.next()) {
            (None, _) => false,
            (Some("auto"), None) => true,
            _ => return None,
        };
        Some(Self {
            wanted: HubWanted(Wanted {
                version: Some(version.to_owned()),
                attempt: attempt.to_owned(),
                // Never from the Hub.
                allow_older: false,
            }),
            automatic,
        })
    }
}

struct Heartbeat<P> {
    inner: P,
    shared: Arc<Shared>,
}

impl<P: V3HeartbeatProvider> V3HeartbeatProvider for Heartbeat<P> {
    fn sample(&self) -> HeartbeatData {
        let mut data = self.inner.sample();
        let standing = self.shared.standing.word().to_owned();
        data.metadata.insert(STANDING_KEY.to_owned(), standing);
        let last = self.shared.last.lock();
        if let Some(last) = &*last.unwrap_or_else(PoisonError::into_inner)
            && let Ok(json) = serde_json::to_string(last)
        {
            data.metadata.insert(LAST_KEY.to_owned(), json);
        }
        let waits = self.shared.waits.lock();
        if let Some(waits) = *waits.unwrap_or_else(PoisonError::into_inner) {
            let word = waits.word().to_owned();
            data.metadata.insert(WAITS_KEY.to_owned(), word);
        }
        data
    }
}

struct Commands<E> {
    inner: E,
    shared: Arc<Shared>,
}

impl<E: V3CommandExecutor> V3CommandExecutor for Commands<E> {
    fn execute(&self, command: CommandRequestData) -> AgentCommandReply {
        self.execute_until(command, &CommandStop::default())
    }

    fn execute_until(&self, command: CommandRequestData, stop: &CommandStop) -> AgentCommandReply {
        let argument = command
            .command
            .strip_prefix(COMMAND)
            .and_then(|rest| rest.strip_prefix(':'));
        let Some(argument) = argument else {
            return match self.shared.begin_work() {
                Some(_until_answered) => self.inner.execute_until(command, stop),
                None => failed(RESTARTS),
            };
        };
        match self.shared.update(argument, &self.inner) {
            Err(problem) => {
                log::warn!("not updated: {problem}");
                failed(&problem)
            }
            Ok(Ready { version, closed }) => {
                let answer = json!({ "status": "accepted", "version": version, "closed": closed });
                AgentCommandReply {
                    status: "ok".to_owned(),
                    output: answer.to_string(),
                    exit_code: Some(0),
                }
            }
        }
    }

    fn terminals(&self) -> Option<Arc<dyn V3Terminals>> {
        self.inner.terminals()
    }

    fn files(&self) -> Option<Arc<dyn V3FileService>> {
        let shared = Arc::clone(&self.shared);
        let inner = self.inner.files()?;
        Some(Arc::new(quiet::Files { inner, shared }))
    }

    fn stacks(&self) -> Option<Arc<dyn V3StackService>> {
        let shared = Arc::clone(&self.shared);
        let inner = self.inner.stacks()?;
        Some(Arc::new(quiet::Stacks { inner, shared }))
    }

    fn logs(&self) -> Option<Arc<LogQueue>> {
        self.inner.logs()
    }

    fn open_sessions(&self) -> usize {
        self.inner.open_sessions()
    }
}

fn failed(problem: &str) -> AgentCommandReply {
    AgentCommandReply {
        status: "error".to_owned(),
        output: json!({ "status": "failed", "error": problem }).to_string(),
        exit_code: Some(1),
    }
}

/// The settings as the service has them, for a command typed by a person.
fn service_settings() -> Environment {
    v3_setup::load_environment(false)
}

#[cfg(test)]
mod tests;
