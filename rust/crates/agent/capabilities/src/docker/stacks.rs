//! Compose stacks for a v3 Hub: which ones there are, and making, changing, starting, stopping
//! and removing them with `docker compose`.
//!
//! The agent keeps the Compose file of a stack it made in `<stacks folder>/<name>/` and touches
//! no other file. A stack that was made elsewhere can be started, stopped and removed by its
//! name, but its file is neither read nor changed. Compose always runs in the form
//! `docker --host H compose [--project-directory D] -p NAME [-f FILE] ACTION`.

mod command;
mod files;
mod runs;

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use data_encoding::HEXLOWER;
use labtether_agent_config::{DockerMode, Settings};
use labtether_agent_core::v3_loop::V3StackService;
use labtether_agent_security::CommandPolicy;
use labtether_agent_security::outbound::Outbound;
use labtether_protocol::{
    ComposeText, DeviceStack, DeviceStackContainer, MAX_STACK_TEXT_BYTES, StackRefusal, StackReply,
    StackRequest,
};
use sha2::{Digest, Sha256};

use super::compose::{self, PROJECT_LABEL, valid_project_name};
use super::compose_actions::detect_compose_cli;
use super::compose_deploy::default_compose_stacks_root;
use super::engine::{self, block_on_once};
use super::inventory::container_name;
use super::raw;
use super::transport::EngineEndpoint;
use crate::Commands;
use command::Ended;
use files::StackFiles;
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

/// Who made a stack with a name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Known {
    No,
    Own,
    Foreign,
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

    fn containers(&self) -> Result<Vec<raw::Container>, StackReply> {
        let found = block_on_once(self.endpoint.get("/containers/json?all=1"));
        let found = found.map(|answer| answer.map(|body| raw::parse_list(&body)));
        match found {
            Ok(Ok(Ok(rows))) => Ok(rows),
            _ => Err(refused(
                StackRefusal::Failed,
                "Docker did not list its containers.",
            )),
        }
    }

    fn list(&self) -> Result<StackReply, StackReply> {
        let mut stacks: Vec<DeviceStack> = Vec::new();
        let rows = self.containers()?;
        let mut room = MAX_CONTAINERS;
        for row in &rows {
            let Some(project) = row.labels.get(PROJECT_LABEL).filter(|it| !it.is_empty()) else {
                continue;
            };
            let at = stacks.iter().position(|stack| stack.name == *project);
            let at = at.unwrap_or_else(|| {
                let (selection, _) = compose::from_labels(&row.labels);
                stacks.push(DeviceStack {
                    name: project.clone(),
                    managed: self.is_own(project, &rows),
                    file: short(&selection.files.join(", "), 2 * MAX_FIELD),
                    ..DeviceStack::default()
                });
                stacks.len() - 1
            });
            if room > 0 {
                room -= 1;
                stacks[at].containers.push(DeviceStackContainer {
                    id: row.id.clone(),
                    name: short(&container_name(&row.names), MAX_FIELD),
                    image: short(&row.image, MAX_FIELD),
                    state: short(&row.state, MAX_FIELD),
                    status: short(&row.status, MAX_FIELD),
                });
            }
        }
        for name in self.files.names() {
            if !stacks.iter().any(|stack| stack.name == name) {
                stacks.push(DeviceStack {
                    name,
                    managed: true,
                    ..DeviceStack::default()
                });
            }
        }
        for stack in &mut stacks {
            if stack.managed {
                stack.file.clear();
            }
            stack.containers.sort_by(|a, b| a.name.cmp(&b.name));
            stack.last_run = self.runs.last(&stack.name).map(|run| run.record);
        }
        stacks.sort_by(|a, b| a.name.cmp(&b.name));
        stacks.truncate(MAX_STACKS);
        Ok(StackReply::Stacks { stacks })
    }

    /// A stack is the agent's own when it holds the file and no container was made from
    /// another one.
    fn is_own(&self, name: &str, rows: &[raw::Container]) -> bool {
        let Some(folder) = self.files.folder_of(name) else {
            return false;
        };
        let mut rows = rows
            .iter()
            .filter(|row| row.labels.get(PROJECT_LABEL).is_some_and(|it| it == name));
        rows.all(|row| {
            let (selection, _) = compose::from_labels(&row.labels);
            super::compose_deploy::same_compose_dir(&selection.dir, &folder)
        })
    }

    fn known(&self, name: &str) -> Result<Known, StackReply> {
        let rows = self.containers()?;
        let has_rows = rows
            .iter()
            .any(|row| row.labels.get(PROJECT_LABEL).is_some_and(|it| it == name));
        Ok(if self.is_own(name, &rows) {
            Known::Own
        } else if has_rows {
            Known::Foreign
        } else {
            Known::No
        })
    }

    fn check(&self, name: &str, text: &ComposeText) -> Ended {
        let folder = match self.files.temporary(&text.0) {
            Ok(folder) => folder,
            Err(reason) => return Ended::could_not(reason),
        };
        self.compose(name, Some(folder.path()), &["config", "--quiet"], SHORT)
    }

    /// `expected` is the version of the text that is replaced. `None` replaces any.
    fn deploy(
        &self,
        name: &str,
        text: &ComposeText,
        replace: bool,
        expected: Option<&str>,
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
        if expected.is_some_and(|it| before.as_deref().map(version_of).as_deref() != Some(it)) {
            let message = format!("The Compose file of {name} has changed since you opened it.");
            return Err(refused(StackRefusal::Changed, message));
        }
        let checked = self.check(name, text);
        if !checked.ok {
            return Ok(checked);
        }
        let folder = match self.files.write(name, &text.0) {
            Ok(folder) => folder,
            Err(reason) => return Ok(Ended::could_not(reason)),
        };
        // A service that was taken out of the text goes away with its container.
        const UP: [&str; 3] = ["up", "--detach", "--remove-orphans"];
        let mut ended = self.compose(name, Some(&folder), &UP, LONG);
        if ended.ok {
            return Ok(ended);
        }
        match before {
            Some(before) => {
                let back = match self.files.write(name, &before) {
                    Ok(folder) => self.compose(name, Some(&folder), &UP, LONG),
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
                let cleaned = self.compose(name, Some(&folder), &down, SHORT);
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
    fn act(&self, name: &str, action: &Action) -> Result<Ended, StackReply> {
        let known = self.known(name)?;
        let folder = match known {
            Known::No => return Err(missing(name)),
            Known::Own => self.files.folder_of(name),
            Known::Foreign => None,
        };
        let folder = folder.as_deref();
        let run = |action: &[&str], limit| self.compose(name, folder, action, limit);
        Ok(match action {
            // `up` also brings back a container that somebody removed.
            Action::Start if known == Known::Own => run(&["up", "--detach", "--no-recreate"], LONG),
            Action::Start => run(&["start"], SHORT),
            Action::Stop => run(&["stop"], SHORT),
            Action::Update if known == Known::Foreign => return Err(foreign(name)),
            Action::Update => {
                let pulled = run(&["pull"], LONG);
                if !pulled.ok {
                    return Ok(pulled);
                }
                pulled.and(run(&["up", "--detach", "--remove-orphans"], LONG))
            }
            Action::Remove { volumes } => {
                let mut action = vec!["down", "--remove-orphans"];
                if *volumes {
                    action.push("--volumes");
                }
                let mut ended = run(&action, SHORT);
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
            | StackRequest::Start { name }
            | StackRequest::Stop { name }
            | StackRequest::Update { name }
            | StackRequest::Remove { name, .. } => name.clone(),
        };
        if !valid_project_name(&name) || name.len() > MAX_NAME {
            return Err(refused(
                StackRefusal::Invalid,
                "Use lowercase letters, numbers, dashes and underscores.",
            ));
        }
        if let StackRequest::Check { text, .. } | StackRequest::Deploy { text, .. } = &request {
            checked_text(text)?;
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
                    StackReply::Text {
                        version: version_of(&text),
                        text: ComposeText(text),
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
            StackRequest::Check { text, .. } => {
                let Ended { ok, output } = self.check(&name, text);
                StackReply::Ran { ok, output }
            }
            StackRequest::Deploy {
                text,
                replace,
                version,
                ..
            } => self.change(&name, "deploy", || {
                self.deploy(&name, text, *replace, version.as_deref())
            }),
            StackRequest::Start { .. } => {
                self.change(&name, "start", || self.act(&name, &Action::Start))
            }
            StackRequest::Stop { .. } => {
                self.change(&name, "stop", || self.act(&name, &Action::Stop))
            }
            StackRequest::Update { .. } => {
                self.change(&name, "update", || self.act(&name, &Action::Update))
            }
            StackRequest::Remove { volumes, .. } => {
                let action = Action::Remove { volumes: *volumes };
                self.change(&name, "remove", || self.act(&name, &action))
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

fn version_of(text: &str) -> String {
    HEXLOWER.encode(&Sha256::digest(text))
}

fn checked_text(text: &ComposeText) -> Result<(), StackReply> {
    let invalid = |message: &str| Err(refused(StackRefusal::Invalid, message));
    if text.0.trim().is_empty() {
        return invalid("The Compose file is empty.");
    }
    if text.0.len() > MAX_STACK_TEXT_BYTES {
        let kilobytes = MAX_STACK_TEXT_BYTES / 1024;
        return invalid(&format!(
            "The Compose file can have at most {kilobytes} KB."
        ));
    }
    if text.0.contains('\0') {
        return invalid("The Compose file is not text.");
    }
    Ok(())
}

fn short(text: &str, most: usize) -> String {
    text.chars().take(most).collect()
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
