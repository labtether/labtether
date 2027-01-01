//! Compose stacks for a v3 Hub: which ones there are, and making, changing, starting, stopping
//! and removing them with `docker compose`.
//!
//! The agent keeps the Compose file of a stack it made in `<stacks folder>/<name>/` and touches
//! no other file. A stack that was made elsewhere can be started, stopped and removed by its
//! name, but its file is neither read nor changed. Compose always runs in the form
//! `docker --host H compose [--project-directory D] -p NAME [-f FILE] ACTION`.

mod command;
mod discovery;
mod files;
mod registry_auth;
mod runs;

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use labtether_agent_config::{DockerMode, Settings};
use labtether_agent_core::v3_loop::V3StackService;
use labtether_agent_security::CommandPolicy;
use labtether_agent_security::outbound::Outbound;
use labtether_protocol::{ComposeText, RegistryAuth, StackRefusal, StackReply, StackRequest};

use super::compose::valid_project_name;
use super::compose_actions::detect_compose_cli;
use super::compose_deploy::default_compose_stacks_root;
use super::engine;
use super::transport::EngineEndpoint;
use crate::Commands;
use command::Ended;
use discovery::Known;
use files::{StackFiles, checked_env, checked_text, version_of};
use runs::{Run, Runs};

const PING_LIMIT: Duration = Duration::from_secs(5);
/// Compose is not installed or removed every minute.
const COMPOSE_CHECK_AGE: Duration = Duration::from_secs(10 * 60);
/// Longest start, stop or check.
const SHORT: Duration = Duration::from_secs(5 * 60);
/// Longest run that can pull images.
const LONG: Duration = Duration::from_secs(25 * 60);
/// Docker's limit for the names that Compose makes.
const MAX_NAME: usize = 63;
const MAX_STACKS: usize = 200;
/// The list has to fit in one frame.
const MAX_CONTAINERS: usize = 400;
const MAX_FIELD: usize = 128;

/// The stacks of this device.
pub(crate) struct HubStacks {
    endpoint: EngineEndpoint,
    policy: Arc<CommandPolicy>,
    files: StackFiles,
    runs: Runs,
    available: AtomicBool,
    compose_seen: Mutex<Option<Instant>>,
}

fn refused(code: StackRefusal, message: impl Into<String>) -> StackReply {
    let message = message.into();
    StackReply::Refused { code, message }
}

impl HubStacks {
    /// `None` when the settings of the device turn Docker off, or name no usable one.
    pub fn new(settings: &Settings, commands: &Commands) -> Option<Self> {
        if settings.docker.mode == DockerMode::Off {
            return None;
        }
        let outbound = Outbound::new(&settings.web_services.proxy.outbound);
        let endpoint = EngineEndpoint::parse(&settings.docker.endpoint, &outbound).ok()?;
        let policy = Arc::clone(&commands.policy);
        Some(Self::with(endpoint, policy, default_compose_stacks_root()))
    }

    pub(super) fn with(
        endpoint: EngineEndpoint,
        policy: Arc<CommandPolicy>,
        folder: PathBuf,
    ) -> Self {
        Self {
            endpoint,
            policy,
            files: StackFiles::new(folder),
            runs: Runs::default(),
            available: AtomicBool::new(false),
            compose_seen: Mutex::new(None),
        }
    }

    /// Only Compose v2 is used; v1 has not been maintained since 2023.
    fn has_compose(&self) -> bool {
        let mut seen = self
            .compose_seen
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if seen.is_some_and(|at| at.elapsed() < COMPOSE_CHECK_AGE) {
            return true;
        }
        let found = detect_compose_cli(&self.policy) == Some(2);
        *seen = found.then(Instant::now);
        found
    }

    /// The `.env` text a stack gets: what was sent, or what is saved when nothing was.
    fn env_for(
        &self,
        name: &str,
        sent: Option<&ComposeText>,
    ) -> Result<Option<String>, StackReply> {
        if let Some(sent) = sent {
            return Ok(Some(sent.0.clone()));
        }
        let saved = self.files.read_env(name);
        if saved.is_none() && self.files.has_env(name) {
            let message = format!("The .env file of {name} could not be read.");
            return Err(refused(StackRefusal::Failed, message));
        }
        Ok(saved)
    }

    fn check(&self, name: &str, text: &ComposeText, env: Option<&str>) -> Ended {
        let folder = match self.files.temporary(&text.0, env) {
            Ok(folder) => folder,
            Err(reason) => return Ended::could_not(reason),
        };
        self.compose(
            name,
            Some(folder.path()),
            &["config", "--quiet"],
            SHORT,
            &[],
        )
    }

    /// `expected` is the version of the text that is replaced. `None` replaces any. Without
    /// `env` the saved `.env` stays.
    fn deploy(
        &self,
        name: &str,
        text: &ComposeText,
        env: Option<&ComposeText>,
        replace: bool,
        expected: Option<&str>,
        registries: &[RegistryAuth],
    ) -> Result<Ended, StackReply> {
        let known = self.known(name)?;
        match known {
            Known::Foreign => return Err(foreign(name)),
            Known::Own if !replace => {
                let message = format!("A stack named {name} already exists.");
                return Err(refused(StackRefusal::Exists, message));
            }
            Known::No if expected.is_some() => return Err(missing(name)),
            Known::Own | Known::No => {}
        }
        let before = self.files.read(name);
        let before_env = self.files.read_env(name);
        let current_ver = before
            .as_deref()
            .map(|compose| version_of(compose, before_env.as_deref()));
        if expected.is_some_and(|it| current_ver.as_deref() != Some(it)) {
            let message = format!("The Compose file of {name} has changed since you opened it.");
            return Err(refused(StackRefusal::Changed, message));
        }
        let env = self.env_for(name, env)?;
        let env = env.as_deref();
        let checked = self.check(name, text, env);
        if !checked.ok {
            return Ok(checked);
        }
        let folder = match self.files.write(name, &text.0, env) {
            Ok(folder) => folder,
            Err(reason) => return Ok(Ended::could_not(reason)),
        };
        // A service that was taken out of the text goes away with its container.
        const UP: [&str; 3] = ["up", "--detach", "--remove-orphans"];
        let mut ended = self.compose(name, Some(&folder), &UP, LONG, registries);
        if ended.ok {
            return Ok(ended);
        }
        match before {
            Some(before) => {
                let back = match self.files.write(name, &before, before_env.as_deref()) {
                    Ok(folder) => self.compose(name, Some(&folder), &UP, LONG, registries),
                    Err(reason) => Ended::could_not(reason),
                };
                if back.ok {
                    ended.add("The stack is back as it was before.");
                } else {
                    ended.add("The stack could not be put back as it was before:");
                    ended.add(&back.output);
                }
            }
            None => {
                let down = ["down", "--remove-orphans"];
                let cleaned = self.compose(name, Some(&folder), &down, SHORT, &[]);
                if cleaned.ok {
                    self.files.remove(name);
                    ended.add("Nothing of the stack is left.");
                } else {
                    ended.add("The containers of the stack could not be removed:");
                    ended.add(&cleaned.output);
                }
            }
        }
        Ok(ended)
    }

    /// Carries out what needs no text.
    fn act(
        &self,
        name: &str,
        action: &Action,
        registries: &[RegistryAuth],
    ) -> Result<Ended, StackReply> {
        let known = self.known(name)?;
        let folder = match known {
            Known::No => return Err(missing(name)),
            Known::Own => self.files.folder_of(name),
            Known::Foreign => None,
        };
        let folder = folder.as_deref();
        let run = |args: &[&str], limit, auth: &[RegistryAuth]| {
            self.compose(name, folder, args, limit, auth)
        };
        Ok(match action {
            // `up` also brings back a container that somebody removed.
            Action::Start if known == Known::Own => {
                run(&["up", "--detach", "--no-recreate"], LONG, registries)
            }
            Action::Start => run(&["start"], SHORT, &[]),
            Action::Stop => run(&["stop"], SHORT, &[]),
            Action::Update if known == Known::Foreign => return Err(foreign(name)),
            Action::Update => {
                let pulled = run(&["pull"], LONG, registries);
                if !pulled.ok {
                    return Ok(pulled);
                }
                pulled.and(run(
                    &["up", "--detach", "--remove-orphans"],
                    LONG,
                    registries,
                ))
            }
            Action::Remove { volumes } => {
                let mut action = vec!["down", "--remove-orphans"];
                if *volumes {
                    action.push("--volumes");
                }
                let mut ended = run(&action, SHORT, &[]);
                if ended.ok && known == Known::Own && !self.files.remove(name) {
                    ended.add("The folder of the stack still has files, so it stays.");
                }
                ended
            }
        })
    }

    fn change(
        &self,
        name: &str,
        action: &'static str,
        work: impl FnOnce() -> Result<Ended, StackReply>,
    ) -> StackReply {
        let run: Run<'_> = match self.runs.begin(name, action) {
            Ok(run) => run,
            Err(message) => return refused(StackRefusal::Busy, message),
        };
        log::info!("the Hub asked for {action} of the stack {name}");
        match work() {
            Ok(ended) => {
                let ok = ended.ok;
                let output = ended.kept_output().to_owned();
                let is_left = !matches!(self.known(name), Ok(Known::No));
                run.finish(ok, &output, is_left);
                StackReply::Ran { ok, output }
            }
            Err(refusal) => {
                run.cancel();
                refusal
            }
        }
    }

    fn carry_out(&self, request: StackRequest) -> Result<StackReply, StackReply> {
        let name = match &request {
            StackRequest::List => return self.list(),
            StackRequest::Text { name }
            | StackRequest::Output { name }
            | StackRequest::Check { name, .. }
            | StackRequest::Deploy { name, .. }
            | StackRequest::Start { name, .. }
            | StackRequest::Stop { name }
            | StackRequest::Update { name, .. }
            | StackRequest::Remove { name, .. } => name.clone(),
        };
        if !valid_project_name(&name) || name.len() > MAX_NAME {
            return Err(refused(
                StackRefusal::Invalid,
                "Use lowercase letters, numbers, dashes and underscores.",
            ));
        }
        match &request {
            StackRequest::Check { text, env, .. } | StackRequest::Deploy { text, env, .. } => {
                checked_text(text)?;
                checked_env(env.as_ref())?;
            }
            _ => {}
        }
        Ok(match &request {
            StackRequest::List => return self.list(),
            StackRequest::Text { .. } => match self.known(&name)? {
                Known::Foreign => return Err(foreign(&name)),
                Known::No => return Err(missing(&name)),
                Known::Own => {
                    let text = self.files.read(&name).ok_or_else(|| {
                        let message = format!("The Compose file of {name} could not be read.");
                        refused(StackRefusal::Failed, message)
                    })?;
                    let env = self.files.read_env(&name);
                    StackReply::Text {
                        version: version_of(&text, env.as_deref()),
                        text: ComposeText(text),
                        env: env.map(ComposeText),
                    }
                }
            },
            StackRequest::Output { .. } => {
                let last = self.runs.last(&name);
                let last = last.ok_or_else(|| {
                    refused(
                        StackRefusal::NotFound,
                        format!("Nothing was done with {name} since the agent started."),
                    )
                })?;
                StackReply::Ran {
                    ok: last.record.ok.unwrap_or(true),
                    output: last.output,
                }
            }
            StackRequest::Check { text, env, .. } => {
                let env = self.env_for(&name, env.as_ref())?;
                let Ended { ok, output } = self.check(&name, text, env.as_deref());
                StackReply::Ran { ok, output }
            }
            StackRequest::Deploy {
                text,
                env,
                replace,
                version,
                registries,
                ..
            } => self.change(&name, "deploy", || {
                self.deploy(
                    &name,
                    text,
                    env.as_ref(),
                    *replace,
                    version.as_deref(),
                    registries,
                )
            }),
            StackRequest::Start { registries, .. } => self.change(&name, "start", || {
                self.act(&name, &Action::Start, registries)
            }),
            StackRequest::Stop { .. } => {
                self.change(&name, "stop", || self.act(&name, &Action::Stop, &[]))
            }
            StackRequest::Update { registries, .. } => self.change(&name, "update", || {
                self.act(&name, &Action::Update, registries)
            }),
            StackRequest::Remove { volumes, .. } => {
                let action = Action::Remove { volumes: *volumes };
                self.change(&name, "remove", || self.act(&name, &action, &[]))
            }
        })
    }
}

enum Action {
    Start,
    Stop,
    Update,
    Remove { volumes: bool },
}

fn foreign(name: &str) -> StackReply {
    let message =
        format!("{name} was not made with LabTether, so its Compose file stays as it is.");
    refused(StackRefusal::Foreign, message)
}

fn missing(name: &str) -> StackReply {
    let message = format!("There is no stack named {name}.");
    refused(StackRefusal::NotFound, message)
}

impl V3StackService for HubStacks {
    fn look(&self) {
        let answers = self.endpoint.exists_if_unix() && engine::ping(&self.endpoint, PING_LIMIT);
        let available = answers && self.has_compose();
        let before = self.available.swap(available, Ordering::Relaxed);
        if available != before {
            let word = if available {
                "available"
            } else {
                "not available"
            };
            log::info!("Docker Compose for the Hub: {word}");
        }
    }

    fn is_available(&self) -> bool {
        self.available.load(Ordering::Relaxed)
    }

    fn answer(&self, request: StackRequest) -> StackReply {
        if !self.is_available() {
            self.look();
        }
        if !self.is_available() {
            let message = "Docker Compose does not run on this device.";
            return refused(StackRefusal::Failed, message);
        }
        self.carry_out(request).unwrap_or_else(|refusal| refusal)
    }
}
