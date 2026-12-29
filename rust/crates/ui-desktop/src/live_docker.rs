//! Asks the Hub for what the Containers page shows: one container, its output, stacks and
//! images. Each of them is asked for only while it is on screen.

use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use labtether_client_core::ClientError;
use labtether_client_core::containers::{
    ContainerChange, ContainerDetailRecord, ImageList, LogLineRecord, LogMessage, UsageRecord,
    VariableRecord, log_path,
};
use labtether_client_core::docker_registries::DockerRegistryRecord;
use labtether_client_core::stacks::{StackAnswer, StackList, StackText};
use labtether_ui_state::HubFailure;
use labtether_ui_state::docker::{DockerRequest, StackKey};
use tokio::sync::{mpsc, watch};

use crate::docker_calls::{self, DockerAnswer};
use crate::live::{Hub, HubUpdate};
use crate::live_events::{Message, quiet_limit};
use crate::tasks::{
    AbortHandle, JoinSet,
    time::{pause, timeout},
};

/// The Hub waits up to 15 seconds for a device, and up to 20 seconds for a change.
const LIMIT: Duration = Duration::from_secs(35);
const OFTEN: Duration = Duration::from_secs(2);
const USUAL: Duration = Duration::from_secs(5);
const SELDOM: Duration = Duration::from_secs(15);
const IMAGES: Duration = Duration::from_secs(60);
/// Nothing new is expected. Another question or a change asks again.
const RARE: Duration = Duration::from_secs(600);
/// The Hub sends a ping on a quiet log every 30 seconds. After this long, it is gone.
const SILENT: Duration = quiet_limit(90);

/// What is on screen of the Containers page. Nothing is on screen while the page is closed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DockerWatch {
    pub is_open: bool,
    /// Docker host and container.
    pub container: Option<(String, String)>,
    /// This person may see how the container is set up, not only what it uses.
    pub looks_inside: bool,
    pub stacks: bool,
    pub images: bool,
    pub registries: bool,
    /// The stack whose last run is shown, with the start of that run and whether it goes on.
    pub output: Option<(StackKey, i64, bool)>,
    /// Something is being created or updated.
    pub is_busy: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogStart {
    pub id: u64,
    pub host: String,
    pub container: String,
    pub tail: u32,
    pub since_unix: Option<i64>,
}

pub enum DockerCommand {
    Watch(DockerWatch),
    /// The environment of a container with its values.
    Values {
        host: String,
        container: String,
    },
    Networks {
        form: u64,
        host: String,
    },
    /// The Compose file of a stack, for the form with this ID.
    StackText {
        form: u64,
        stack: StackKey,
    },
    /// How a stack that somebody waits for has ended.
    HowItEnded(StackKey),
    Submit(u64, DockerRequest),
    /// Reads the output of a container, or stops reading.
    Log(Option<LogStart>),
}

type Answer<T> = Result<T, HubFailure>;

pub enum DockerUpdate {
    /// The container that the answer is about comes along: a person may look at another one.
    Container(String, Answer<Box<ContainerDetailRecord>>),
    Usage(String, UsageRecord),
    Values(String, Answer<Vec<VariableRecord>>),
    Networks {
        form: u64,
        host: String,
        names: Vec<String>,
    },
    StackText(u64, Answer<StackText>),
    HowItEnded(StackKey, Option<StackAnswer>),
    Output(StackKey, Answer<StackAnswer>),
    Submitted(u64, Answer<DockerAnswer>),
    Stacks(Answer<StackList>),
    Images(Answer<ImageList>),
    Registries(Answer<Vec<DockerRegistryRecord>>),
    Changes(Vec<ContainerChange>),
    Lines {
        log: u64,
        skipped: u64,
        lines: Vec<LogLineRecord>,
    },
    /// The first lines can come now.
    LogOpened(u64),
    /// `None` when the connection was lost.
    LogEnded(u64, Option<String>),
}

impl DockerCommand {
    /// The answer while there is no Hub, for what somebody waits for.
    pub(crate) fn refused(self, failure: HubFailure) -> Option<DockerUpdate> {
        match self {
            Self::Submit(id, _) => Some(DockerUpdate::Submitted(id, Err(failure))),
            Self::StackText { form, .. } => Some(DockerUpdate::StackText(form, Err(failure))),
            Self::Values { container, .. } => Some(DockerUpdate::Values(container, Err(failure))),
            Self::Log(Some(log)) => Some(DockerUpdate::LogEnded(log.id, None)),
            Self::Watch(_) | Self::Networks { .. } | Self::HowItEnded(_) | Self::Log(None) => None,
        }
    }
}

/// What to ask, how often, and how often a change made it worth asking again at once.
#[derive(Debug, Clone, Default)]
struct Asked {
    watch: DockerWatch,
    changes: u64,
}

#[derive(Clone)]
struct Asker {
    hub: Hub,
    updates: mpsc::UnboundedSender<HubUpdate>,
}

pub(crate) struct LiveDocker {
    asker: Asker,
    asked: watch::Sender<Asked>,
    /// Ends with this.
    tasks: JoinSet<()>,
    is_asking: bool,
    log: Option<AbortHandle>,
}

impl LiveDocker {
    pub(crate) fn new(hub: &Hub, updates: &mpsc::UnboundedSender<HubUpdate>) -> Self {
        let asker = Asker {
            hub: hub.clone(),
            updates: updates.clone(),
        };
        let (asked, _) = watch::channel(Asked::default());
        Self {
            asker,
            asked,
            tasks: JoinSet::new(),
            is_asking: false,
            log: None,
        }
    }

    /// Something changed, so what is on screen is out of date.
    pub(crate) fn ask_again(&mut self) {
        self.asked.send_modify(|asked| asked.changes += 1);
    }

    pub(crate) fn take(&mut self, command: DockerCommand) {
        while self.tasks.try_join_next().is_some() {}
        let asker = self.asker.clone();
        match command {
            DockerCommand::Watch(watch) => {
                if !std::mem::replace(&mut self.is_asking, true) {
                    self.start_asking();
                }
                self.asked.send_modify(|asked| asked.watch = watch);
            }
            DockerCommand::Log(start) => {
                if let Some(log) = self.log.take() {
                    log.abort();
                }
                if let Some(start) = start {
                    self.log = Some(self.tasks.spawn(async move { asker.read_log(start).await }));
                }
            }
            DockerCommand::Submit(id, request) => {
                let asked = self.asked.clone();
                self.tasks.spawn(async move {
                    let call = docker_calls::submit(&asker.hub.client, request);
                    let answer = asker.finish(call).await;
                    asker.send(DockerUpdate::Submitted(id, answer));
                    asked.send_modify(|asked| asked.changes += 1);
                });
            }
            command => {
                self.tasks.spawn(async move { asker.answer(command).await });
            }
        }
    }

    /// One task for each part of the page, so a device that does not answer holds up nothing
    /// else. They sleep while their part is not on screen.
    fn start_asking(&mut self) {
        let mut start = |part: Part| {
            let (asker, asked) = (self.asker.clone(), self.asked.subscribe());
            self.tasks.spawn(asker.keep_asking(asked, part));
        };
        start(|asked| {
            let container = asked.watch.container.clone();
            let container = container.filter(|_| asked.watch.looks_inside);
            Some((Question::Container(container?), USUAL))
        });
        start(|asked| Some((Question::Usage(asked.watch.container.clone()?), USUAL)));
        start(|asked| {
            let pause = if asked.watch.is_busy { OFTEN } else { SELDOM };
            asked.watch.stacks.then_some((Question::Stacks, pause))
        });
        start(|asked| asked.watch.images.then_some((Question::Images, IMAGES)));
        start(|asked| {
            asked
                .watch
                .registries
                .then_some((Question::Registries, IMAGES))
        });
        start(|asked| {
            let pause = if asked.watch.is_busy { OFTEN } else { SELDOM };
            asked.watch.is_open.then_some((Question::Changes, pause))
        });
        start(|asked| {
            let (stack, _, is_running) = asked.watch.output.clone()?;
            Some((
                Question::Output(stack),
                if is_running { OFTEN } else { RARE },
            ))
        });
    }
}

/// Which question a task asks now, and how long it waits before it asks again.
type Part = fn(&Asked) -> Option<(Question, Duration)>;

#[derive(Debug, Clone, PartialEq, Eq)]
enum Question {
    Container((String, String)),
    Usage((String, String)),
    Stacks,
    Images,
    Registries,
    Changes,
    Output(StackKey),
}

impl Asker {
    fn send(&self, update: DockerUpdate) {
        let _ = self.updates.send(HubUpdate::Docker(update));
    }

    async fn finish<T>(&self, call: impl Future<Output = Result<T, ClientError>>) -> Answer<T> {
        match timeout(LIMIT, call).await {
            Ok(Ok(answer)) => Ok(answer),
            Ok(Err(error)) => Err(self.hub.explain(&error).await),
            Err(_) => Err(HubFailure::NoAnswer),
        }
    }

    async fn keep_asking(self, mut asked: watch::Receiver<Asked>, part: Part) {
        loop {
            let (now, changes) = {
                let asked = asked.borrow_and_update();
                (part(&asked), asked.changes)
            };
            let run = async {
                let Some((question, rest)) = &now else {
                    return std::future::pending().await;
                };
                self.ask(question).await;
                pause(*rest).await;
            };
            // A question that nobody has any more is dropped, with its answer.
            let is_other = |asked: &Asked| part(asked) != now || asked.changes != changes;
            tokio::select! {
                () = run => {}
                goes_on = async { asked.wait_for(is_other).await.is_ok() } => if !goes_on {
                    return;
                },
            }
        }
    }

    async fn ask(&self, question: &Question) {
        let client = &self.hub.client;
        let update = match question {
            Question::Container((host, id)) => {
                let answer = self.finish(client.container(host, id)).await;
                DockerUpdate::Container(id.clone(), answer.map(Box::new))
            }
            Question::Usage((host, id)) => {
                // Why it is not there stands in the answer to the other question.
                let Ok(usage) = self.finish(client.container_usage(host, id)).await else {
                    return;
                };
                DockerUpdate::Usage(id.clone(), usage)
            }
            Question::Stacks => DockerUpdate::Stacks(self.finish(client.stacks()).await),
            Question::Images => DockerUpdate::Images(self.finish(client.images()).await),
            Question::Registries => {
                DockerUpdate::Registries(self.finish(client.list_docker_registries()).await)
            }
            Question::Changes => {
                let Ok(changes) = self.finish(client.container_changes()).await else {
                    return;
                };
                DockerUpdate::Changes(changes)
            }
            Question::Output(stack) => {
                let call = client.stack_output(&stack.place, &stack.name);
                DockerUpdate::Output(stack.clone(), self.finish(call).await)
            }
        };
        self.send(update);
    }

    /// Questions that are asked once.
    async fn answer(&self, command: DockerCommand) {
        let client = &self.hub.client;
        self.send(match command {
            DockerCommand::Values { host, container } => {
                let call = client.container_environment(&host, &container);
                let answer = self.finish(call).await;
                DockerUpdate::Values(container, answer)
            }
            DockerCommand::Networks { form, host } => {
                let call = client.docker_networks(&host);
                // Without the names, a person can still type one.
                let names = self.finish(call).await.unwrap_or_default();
                DockerUpdate::Networks { form, host, names }
            }
            DockerCommand::StackText { form, stack } => {
                let call = client.stack_text(&stack.place, &stack.name);
                DockerUpdate::StackText(form, self.finish(call).await)
            }
            DockerCommand::HowItEnded(stack) => {
                let call = client.stack_output(&stack.place, &stack.name);
                let answer = self.finish(call).await.ok();
                DockerUpdate::HowItEnded(stack, answer)
            }
            DockerCommand::Watch(_) | DockerCommand::Submit(..) | DockerCommand::Log(_) => return,
        });
    }

    async fn read_log(&self, start: LogStart) {
        let log = start.id;
        let path = log_path(&start.host, &start.container, start.tail, start.since_unix);
        let events = self.hub.events.as_ref();
        let (Ok(path), Some(events)) = (path, events) else {
            return self.send(DockerUpdate::LogEnded(log, None));
        };
        let Some(mut socket) = events.open_at(&format!("/{path}")).await else {
            return self.send(DockerUpdate::LogEnded(log, None));
        };
        self.send(DockerUpdate::LogOpened(log));
        let mut end = None;
        while let Ok(Some(Ok(message))) = timeout(SILENT, socket.next()).await {
            match message {
                Message::Text(text) => match serde_json::from_str(text.as_str()) {
                    Ok(LogMessage::Lines { skipped, lines }) => self.send(DockerUpdate::Lines {
                        log,
                        skipped,
                        lines,
                    }),
                    Ok(LogMessage::End { reason }) => {
                        end = Some(reason);
                        break;
                    }
                    Err(_) => break,
                },
                Message::Ping(data) => {
                    if socket.send(Message::Pong(data)).await.is_err() {
                        break;
                    }
                }
                Message::Close(_) => break,
                _ => {}
            }
        }
        self.send(DockerUpdate::LogEnded(log, end));
    }
}
