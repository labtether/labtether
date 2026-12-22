//! The loop that keeps the pages in step with the Hub.
//!
//! What is on screen is asked for every few seconds, the rest once a minute. The Hub answers
//! "unchanged" to most of it, and its event stream says at once when a device or an alert
//! changed. Requests run next to each other, so a slow action does not hold up the pages.

use std::collections::BTreeMap;
use std::time::Duration;

use labtether_client_core::HubClient;
use labtether_client_core::hub_records::NodeRecord;
use labtether_ui_state::forms::{FormAnswer, FormRequest};
use labtether_ui_state::{DeviceQuery, HubAction, HubFailure};
use tokio::sync::{mpsc, watch};
use tokio::task::{AbortHandle, JoinSet};
use tokio::time::{Instant, MissedTickBehavior, sleep_until, timeout};

use crate::device_watch;
use crate::hub_calls;
use crate::hub_lists::{FullSyncSnapshot, List, ListSet, ListTags, Outcome, fetch_lists};
use crate::live::{ActionAnswer, Hub, HubCommand, HubUpdate, REQUEST_TIMEOUT};
use crate::live_docker::LiveDocker;
use crate::live_events::HubEvent;
use crate::live_files::LiveFiles;
use crate::live_incidents::LiveIncidents;
use crate::services::{LogQuery, Watch};

/// The Hub waits up to 20 seconds for a device before it says that a run is still going on.
const ACTION_TIMEOUT: Duration = Duration::from_secs(35);
/// Several events often come together, such as a device and its alert.
const EVENT_PAUSE: Duration = Duration::from_millis(200);
/// With the event stream, devices are only asked for to show when they were last seen.
const POLLS_PER_FLEET: u32 = 3;
const POLLS_PER_ROUND: u32 = 12;

/// What to ask the Hub for next.
#[derive(Debug, Clone, Copy, Default)]
struct Due {
    fleet: bool,
    lists: ListSet,
}

#[derive(Debug, Clone, Default)]
struct Tags {
    nodes: Option<String>,
    alerts: Option<String>,
    lists: ListTags,
}

struct Synced {
    asked: Due,
    /// Names of all devices by ID, when the list of devices is new.
    names: Option<BTreeMap<String, String>>,
    fleet_is_new: bool,
    lists: FullSyncSnapshot,
    /// Which log lines it asked for.
    logs: Option<LogQuery>,
    tags: Tags,
}

enum Finished {
    Sync(Box<Result<Synced, HubFailure>>),
    Action(HubAction, Result<ActionAnswer, HubFailure>),
    Form(u64, Result<FormAnswer, HubFailure>),
}

pub(crate) struct HubSync {
    hub: Hub,
    poll_interval: Duration,
    updates: mpsc::UnboundedSender<HubUpdate>,
    watch: Option<Watch>,
    /// What [`device_watch`] asks for.
    device: watch::Sender<Option<DeviceQuery>>,
    tasks: JoinSet<Finished>,
    files: LiveFiles,
    docker: LiveDocker,
    incidents: LiveIncidents,
    syncing: bool,
    due: Due,
    tags: Tags,
    /// Lists that this person or key may not see. Asking again gives the same answer.
    closed: ListSet,
    names: Option<BTreeMap<String, String>>,
    /// Answers that go out after the next lists, so that the page already shows the result.
    after_lists: Vec<HubUpdate>,
    after_this_sync: Vec<HubUpdate>,
    last_fleet: Instant,
    last_round: Instant,
    online: bool,
    events_tx: mpsc::UnboundedSender<HubEvent>,
    events_rx: mpsc::UnboundedReceiver<HubEvent>,
    listener: Option<AbortHandle>,
    events_flow: bool,
    /// When to look at the devices after an event.
    look_at: Option<Instant>,
}

impl HubSync {
    pub(crate) fn new(
        hub: Hub,
        poll_interval: Duration,
        updates: mpsc::UnboundedSender<HubUpdate>,
        watch: Option<Watch>,
    ) -> Self {
        let (events_tx, events_rx) = mpsc::unbounded_channel();
        let now = Instant::now();
        let open = watch.as_ref().and_then(|watch| watch.device.clone());
        let (device, queries) = watch::channel(open);
        tokio::spawn(device_watch::run(hub.clone(), queries, updates.clone()));
        Self {
            docker: LiveDocker::new(&hub, &updates),
            hub,
            poll_interval,
            updates,
            watch,
            device,
            tasks: JoinSet::new(),
            files: LiveFiles::new(),
            incidents: LiveIncidents::new(poll_interval),
            syncing: false,
            due: Self::everything(),
            tags: Tags::default(),
            closed: ListSet::default(),
            names: None,
            after_lists: Vec::new(),
            after_this_sync: Vec::new(),
            last_fleet: now,
            last_round: now,
            online: false,
            events_tx,
            events_rx,
            listener: None,
            events_flow: false,
            look_at: None,
        }
    }

    fn everything() -> Due {
        Due {
            fleet: true,
            lists: ListSet::all().with(ListSet::of(&[List::CaFingerprint])),
        }
    }

    pub(crate) async fn run(mut self, commands: &mut mpsc::UnboundedReceiver<HubCommand>) {
        let mut ticker = tokio::time::interval(self.poll_interval);
        ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);
        while !self.updates.is_closed() {
            self.start_sync();
            let look_at = self.look_at;
            let look = async {
                match look_at {
                    Some(at) => sleep_until(at).await,
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                biased;
                command = commands.recv() => match command {
                    Some(command) => self.take_command(command),
                    None => break,
                },
                Some(event) = self.events_rx.recv() => self.take_event(event),
                Some(finished) = self.tasks.join_next() => match finished {
                    Ok(finished) => self.finish(finished),
                    Err(_) => self.syncing = false,
                },
                () = look => {
                    self.look_at = None;
                    self.due.fleet = true;
                    self.want(self.waiting_for());
                }
                _ = ticker.tick() => self.tick(),
            }
        }
    }

    fn send(&self, update: HubUpdate) {
        let _ = self.updates.send(update);
    }

    fn want(&mut self, lists: ListSet) {
        self.due.lists = self.due.lists.with(lists);
    }

    /// The lists of the page on screen.
    fn on_screen(&self) -> ListSet {
        self.watch
            .as_ref()
            .map_or_else(ListSet::default, |watch| ListSet::of_page(watch.page))
    }

    /// The list that says whether the new device has arrived.
    fn waiting_for(&self) -> ListSet {
        match &self.watch {
            Some(watch) if watch.adding_device => ListSet::of(&[List::EnrollmentTokens]),
            _ => ListSet::default(),
        }
    }

    fn tick(&mut self) {
        self.due.fleet |= !self.events_flow
            || !self.online
            || self.last_fleet.elapsed() >= self.poll_interval * POLLS_PER_FLEET;
        if self.last_round.elapsed() >= self.poll_interval * POLLS_PER_ROUND {
            self.want(ListSet::all());
        }
        self.want(self.on_screen().with(self.waiting_for()));
    }

    fn take_command(&mut self, command: HubCommand) {
        match command {
            HubCommand::Refresh => {
                self.closed = ListSet::default();
                self.due = Self::everything();
            }
            HubCommand::Watch(watch) => self.look_elsewhere(watch),
            HubCommand::Files(command) => self.files.take(command, &self.hub, &self.updates),
            // The sign-in is over.
            HubCommand::Code(_) => {}
            HubCommand::Docker(command) => self.docker.take(command),
            HubCommand::Incidents(command) => {
                self.incidents.take(command, &self.hub, &self.updates);
            }
            HubCommand::Run(action) => {
                let hub = self.hub.clone();
                self.tasks.spawn(async move {
                    let call = hub_calls::send(&hub.client, &action);
                    let result = finish_call(&hub, call).await;
                    Finished::Action(action, result)
                });
            }
            HubCommand::OpenTerminal(request) => {
                tokio::spawn(request.run(self.hub.clone()));
            }
            HubCommand::Submit(id, request) => {
                let hub = self.hub.clone();
                self.tasks
                    .spawn(async move { Finished::Form(id, submit(&hub, request).await) });
            }
        }
    }

    fn look_elsewhere(&mut self, watch: Watch) {
        self.device.send_if_modified(|open| {
            let changed = *open != watch.device;
            open.clone_from(&watch.device);
            changed
        });
        let old = self.watch.replace(watch);
        let new = self.watch.as_ref();
        if old.as_ref().and_then(|watch| watch.logs.as_ref()) != new.and_then(|w| w.logs.as_ref()) {
            self.tags.lists.forget_logs();
        }
        self.due.fleet = true;
        self.want(self.on_screen().with(self.waiting_for()));
    }

    fn take_event(&mut self, event: HubEvent) {
        self.events_flow = event != HubEvent::Disconnected;
        // Something may have changed while nobody was listening, too.
        self.look_at
            .get_or_insert_with(|| Instant::now() + EVENT_PAUSE);
    }

    fn start_sync(&mut self) {
        if self.syncing || !(self.due.fleet || !self.due.lists.is_empty()) {
            return;
        }
        let mut asked = std::mem::take(&mut self.due);
        asked.lists = asked.lists.without(self.closed);
        let logs = self.log_query();
        if !asked.fleet && asked.lists.is_empty() {
            return;
        }
        self.syncing = true;
        self.after_this_sync.append(&mut self.after_lists);
        let (hub, tags, updates) = (self.hub.clone(), self.tags.clone(), self.updates.clone());
        self.tasks.spawn(async move {
            Finished::Sync(Box::new(sync(hub, tags, asked, logs, updates).await))
        });
    }

    /// Before the first page is drawn, the newest lines of all devices.
    fn log_query(&self) -> Option<LogQuery> {
        match &self.watch {
            Some(watch) => watch.logs.clone(),
            None => Some(LogQuery::default()),
        }
    }

    fn finish(&mut self, finished: Finished) {
        match finished {
            Finished::Sync(result) => {
                self.syncing = false;
                match *result {
                    Ok(synced) => self.synced(synced),
                    Err(failure) => {
                        self.online = false;
                        self.send(HubUpdate::SyncFailed(failure));
                    }
                }
                for answer in std::mem::take(&mut self.after_this_sync) {
                    self.send(answer);
                }
            }
            Finished::Action(action, result) => {
                self.docker.ask_again();
                // The session is gone, so there is nothing left to ask.
                let ends = matches!(action, HubAction::SignOut(_)) && result.is_ok();
                let waits = result.is_ok() && !ends;
                self.answer(HubUpdate::ActionDone { action, result }, waits, !ends);
            }
            Finished::Form(id, result) => {
                let waits = matches!(
                    result,
                    Ok(FormAnswer::Done | FormAnswer::Saved(_))
                        | Err(HubFailure::GroupChanged | HubFailure::RecordChanged)
                );
                self.answer(HubUpdate::FormDone { id, result }, waits, true);
            }
        }
    }

    fn answer(&mut self, answer: HubUpdate, waits: bool, look: bool) {
        if waits {
            self.after_lists.push(answer);
        } else {
            self.send(answer);
        }
        if look {
            self.due.fleet = true;
            self.want(ListSet::all());
        }
    }

    fn synced(&mut self, synced: Synced) {
        let Synced {
            asked,
            names,
            fleet_is_new,
            lists,
            logs,
            tags,
        } = synced;
        let now = Instant::now();
        if asked.fleet {
            self.last_fleet = now;
            if !self.online {
                self.come_online();
                self.want(ListSet::all().without(asked.lists));
            }
        }
        self.tags = tags;
        if self.log_query() != logs {
            // A person looks at other lines now, or paused them.
            self.tags.lists.forget_logs();
        }
        self.closed = self.closed.with(lists.with_outcome(Outcome::NotAllowed));
        self.tags.lists.forget_what_shows(&lists);
        if ListSet::all()
            .without(asked.lists.with(self.closed))
            .is_empty()
        {
            self.last_round = now;
        }
        if let Some(names) = names {
            let old = self.names.replace(names);
            if old.is_some() && old != self.names {
                // Other lists name devices, so their rows are not right any more.
                self.tags.lists = ListTags::default();
                self.want(ListSet::all());
            }
        }
        // Is it only this list, or is the Hub gone?
        self.due.fleet |= !asked.fleet && lists.with_outcome(Outcome::Failed) != ListSet::default();
        if lists.has_news() {
            self.send(HubUpdate::Lists(Box::new(lists)));
        } else if !fleet_is_new {
            self.send(HubUpdate::Unchanged);
        }
    }

    /// The Hub answers for the first time, or again.
    fn come_online(&mut self) {
        self.online = true;
        self.events_flow = false;
        if let Some(listener) = self.listener.take() {
            listener.abort();
        }
        if let Some(stream) = self.hub.events.clone() {
            let listening = tokio::spawn(stream.listen(self.events_tx.clone()));
            self.listener = Some(listening.abort_handle());
        }
    }
}

/// Asks for devices, alerts and lists at once. Devices and alerts go to the pages as soon as
/// they are here. The lists are no use when the Hub does not even name its devices.
async fn sync(
    hub: Hub,
    mut tags: Tags,
    asked: Due,
    logs: Option<LogQuery>,
    updates: mpsc::UnboundedSender<HubUpdate>,
) -> Result<Synced, HubFailure> {
    let Tags {
        nodes: nodes_tag,
        alerts: alerts_tag,
        lists: list_tags,
    } = &mut tags;
    let client = &hub.client;
    let fleet = async {
        if !asked.fleet {
            return Ok((None, false));
        }
        let (nodes, alerts) = tokio::try_join!(
            changed(client, "api/v2/nodes", nodes_tag),
            changed(client, "api/v2/alerts", alerts_tag),
        )?;
        let names = nodes.as_deref().map(names_of);
        let is_new = nodes.is_some() || alerts.is_some();
        if is_new {
            let _ = updates.send(HubUpdate::Fleet { nodes, alerts });
        }
        Ok((names, is_new))
    };
    let lists = async { Ok(fetch_lists(client, list_tags, asked.lists, logs.as_ref()).await) };
    match tokio::try_join!(fleet, lists) {
        Ok(((names, fleet_is_new), lists)) => Ok(Synced {
            asked,
            names,
            fleet_is_new,
            lists,
            logs,
            tags,
        }),
        Err(Some(error)) => Err(hub.explain(&error).await),
        Err(None) => Err(HubFailure::NoAnswer),
    }
}

/// `Err(None)` when there was no answer in time.
async fn changed<T: for<'de> serde::Deserialize<'de>>(
    client: &HubClient,
    path: &str,
    tag: &mut Option<String>,
) -> Result<Option<Vec<T>>, Option<labtether_client_core::ClientError>> {
    let answer = timeout(
        REQUEST_TIMEOUT,
        client.read_if_changed(path, tag.as_deref()),
    );
    let Some((list, new_tag)) = answer.await.map_err(|_| None)?.map_err(Some)? else {
        return Ok(None);
    };
    *tag = new_tag;
    Ok(Some(list))
}

fn names_of(nodes: &[NodeRecord]) -> BTreeMap<String, String> {
    nodes
        .iter()
        .map(|node| (node.asset_id.clone(), node.name.clone()))
        .collect()
}

async fn submit(hub: &Hub, request: FormRequest) -> Result<FormAnswer, HubFailure> {
    finish_call(hub, hub_calls::submit(&hub.client, request)).await
}

async fn finish_call<T>(
    hub: &Hub,
    call: impl Future<Output = Result<T, labtether_client_core::ClientError>>,
) -> Result<T, HubFailure> {
    match timeout(ACTION_TIMEOUT, call).await {
        Ok(Ok(answer)) => Ok(answer),
        Ok(Err(error)) => Err(hub.explain(&error).await),
        Err(_) => Err(HubFailure::NoAnswer),
    }
}
