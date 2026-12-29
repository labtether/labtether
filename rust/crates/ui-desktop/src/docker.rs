//! What a person does on the Containers page, and what the Hub answers.

use gpui::{
    AppContext, Context, Entity, FocusHandle, FollowMode, ListAlignment, ListState, Subscription,
    px,
};
use labtether_client_core::containers::ContainerDetailRecord;
use labtether_client_core::stacks::StackAnswer;
use labtether_ui_kit::{Icon, TextInput, TextInputEvent};
use labtether_ui_state::docker::{
    ContainerKey, DockerAction, DockerField, DockerRequest, DockerVerb, DockerView, LogState,
    LogView, StackKey, StackWords,
};
use labtether_ui_state::{HubAction, HubFailure, Page, Target, ToastLevel};

use crate::live_docker::{DockerCommand, DockerUpdate, DockerWatch, LogStart};
use crate::{Clock, DesktopShell};

const NO_HUB: &str = "Not connected to a Hub.";

/// The parts of the page that are not in the state: text fields and the place in the log.
pub(crate) struct DockerUi {
    /// Finds lines in the open log.
    pub search: Entity<TextInput>,
    pub log_list: ListState,
    /// While a form is open.
    pub fields: Vec<(DockerField, Entity<TextInput>)>,
    pub submit: Option<FocusHandle>,
    pub form_subscriptions: Vec<Subscription>,
    /// What a form sent, until the Hub answers.
    pub sent: Option<(u64, DockerRequest)>,
    /// What the Hub side knows about the page, and in which connection.
    pub watched: Option<(u64, DockerWatch)>,
    last_number: u64,
}

impl DockerUi {
    pub(crate) fn new(
        subscriptions: &mut Vec<Subscription>,
        cx: &mut Context<DesktopShell>,
    ) -> Self {
        let search = cx.new(|cx| {
            TextInput::new("container-log-search", "Search the log", cx)
                .placeholder("Search the log")
                .leading(Icon::Search)
        });
        subscriptions.push(cx.subscribe(&search, |shell, input, event, cx| {
            let TextInputEvent::Changed = event;
            let query = input.read(cx).text().to_owned();
            shell.search_container_log(&query, cx);
        }));
        let log_list = ListState::new(0, ListAlignment::Top, px(200.0));
        log_list.set_follow_mode(FollowMode::Tail);
        Self {
            search,
            log_list,
            fields: Vec::new(),
            submit: None,
            form_subscriptions: Vec::new(),
            sent: None,
            watched: None,
            last_number: 0,
        }
    }

    pub(crate) fn field(&self, field: DockerField) -> Option<&Entity<TextInput>> {
        let found = self.fields.iter().find(|(known, _)| *known == field)?;
        Some(&found.1)
    }

    /// What was typed, such as a password, goes with the form.
    pub(crate) fn close_form(&mut self) {
        self.fields.clear();
        self.submit = None;
        self.form_subscriptions.clear();
    }

    pub(crate) fn next_number(&mut self) -> u64 {
        self.last_number += 1;
        self.last_number
    }
}

impl DesktopShell {
    pub(crate) fn send_docker(&self, command: DockerCommand) -> bool {
        let Some(session) = &self.session else {
            return false;
        };
        session.services.docker(command);
        true
    }

    /// What the Hub should be asked for again and again.
    pub(crate) fn docker_watch(&self) -> DockerWatch {
        let docker = &self.state.infra.docker;
        if self.state.active_page != Page::Containers {
            return DockerWatch::default();
        }
        let container = match (&docker.view, &docker.log) {
            (DockerView::Containers, None) => docker.selected.as_ref().and_then(|key| {
                let id = self.container_id(key)?;
                Some((key.host.clone(), id))
            }),
            _ => None,
        };
        let stacks = docker.view == DockerView::Stacks;
        let selected = docker.selected_stack().filter(|_| stacks);
        let output = selected.and_then(|stack| {
            let run = stack.last_run.as_ref()?;
            stack.device_id.as_ref()?;
            let may = self.state.can("docker:write");
            may.then(|| (StackKey::of(stack), run.started_unix, run.ok.is_none()))
        });
        let runs = output.as_ref().is_some_and(|(_, _, runs)| *runs);
        DockerWatch {
            is_open: true,
            container,
            looks_inside: self.state.can_look_inside("docker:read"),
            stacks: stacks || !docker.followed_stacks.is_empty(),
            images: docker.view == DockerView::Images,
            registries: true,
            output,
            is_busy: runs
                || !docker.followed.is_empty()
                || !docker.followed_stacks.is_empty()
                || docker.running_changes().next().is_some(),
        }
    }

    fn container_id(&self, key: &ContainerKey) -> Option<String> {
        let mut all = self.state.infra.containers.iter();
        let found = all.find(|container| key.names(container))?;
        Some(found.id.clone())
    }

    pub(crate) fn show_docker_view(&mut self, view: DockerView, cx: &mut Context<Self>) {
        self.close_container_log(cx);
        self.state.infra.docker.view = view;
        self.state.infra.show_container_hosts = false;
        self.state.infra.docker.show_registries = false;
        cx.notify();
    }

    pub(crate) fn select_container(&mut self, key: ContainerKey, cx: &mut Context<Self>) {
        let infra = &mut self.state.infra;
        infra.show_container_hosts = false;
        infra.docker.show_registries = false;
        infra.docker.view = DockerView::Containers;
        infra.docker.select(Some(key));
        cx.notify();
    }

    pub(crate) fn close_docker_panel(&mut self, cx: &mut Context<Self>) {
        let infra = &mut self.state.infra;
        if infra.docker.log.is_some() {
            return self.close_container_log(cx);
        }
        if infra.docker.show_registries {
            infra.docker.show_registries = false;
            cx.notify();
            return;
        }
        match infra.docker.view {
            DockerView::Containers if infra.show_container_hosts => {
                infra.show_container_hosts = false;
            }
            DockerView::Containers => infra.docker.select(None),
            DockerView::Stacks => infra.docker.select_stack(None),
            DockerView::Images => {}
        }
        cx.notify();
    }

    /// Shows the environment with its values, or hides them again.
    pub(crate) fn toggle_container_values(&mut self, cx: &mut Context<Self>) {
        let docker = &mut self.state.infra.docker;
        if docker.values.take().is_none()
            && let Some(key) = docker.selected.clone()
            && let Some(container) = self.container_id(&key)
        {
            let host = key.host;
            self.send_docker(DockerCommand::Values { host, container });
        }
        cx.notify();
    }

    pub(crate) fn open_container_log(
        &mut self,
        key: ContainerKey,
        host_name: String,
        cx: &mut Context<Self>,
    ) {
        let Some(container) = self.container_id(&key) else {
            return;
        };
        let id = self.docker.next_number();
        self.docker
            .search
            .update(cx, |input, cx| input.set_text("", cx));
        self.docker.log_list.reset(0);
        self.docker.log_list.set_follow_mode(FollowMode::Tail);
        let log = LogView::new(id, key, container, host_name);
        self.state.infra.docker.log = Some(log);
        self.read_container_log(None);
        cx.notify();
    }

    pub(crate) fn close_container_log(&mut self, cx: &mut Context<Self>) {
        if self.state.infra.docker.log.take().is_some() {
            self.send_docker(DockerCommand::Log(None));
            self.docker.log_list.reset(0);
            cx.notify();
        }
    }

    fn read_container_log(&mut self, since_unix: Option<i64>) {
        let Some(log) = &self.state.infra.docker.log else {
            return;
        };
        let start = LogStart {
            id: log.id,
            host: log.key.host.clone(),
            container: log.container_id.clone(),
            tail: log.tail,
            since_unix,
        };
        let sent = self.send_docker(DockerCommand::Log(Some(start)));
        if !sent && let Some(log) = &mut self.state.infra.docker.log {
            log.state = LogState::Ended {
                reason: NO_HUB.to_owned(),
                unix: Clock::system().now_unix(),
            };
        }
    }

    /// Reads the log again with another number of old lines.
    pub(crate) fn set_log_tail(&mut self, tail: u32, cx: &mut Context<Self>) {
        let id = self.docker.next_number();
        let Some(log) = &mut self.state.infra.docker.log else {
            return;
        };
        log.restart(id, tail);
        self.docker.log_list.reset(0);
        self.docker.log_list.set_follow_mode(FollowMode::Tail);
        self.read_container_log(None);
        cx.notify();
    }

    /// Stops reading, or goes on after the last line that came.
    pub(crate) fn toggle_log_pause(&mut self, cx: &mut Context<Self>) {
        let id = self.docker.next_number();
        let now = Clock::system().now_unix();
        let Some(log) = &mut self.state.infra.docker.log else {
            return;
        };
        if log.is_reading() {
            log.state = LogState::Paused(now);
            self.send_docker(DockerCommand::Log(None));
        } else {
            // An update gave the container a new ID.
            let key = log.key.clone();
            let container = self.container_id(&key);
            let Some(log) = &mut self.state.infra.docker.log else {
                return;
            };
            if let Some(container) = container {
                log.container_id = container;
            }
            log.resume(id);
            let since = log.last_time().and_then(second_of);
            self.read_container_log(since);
        }
        cx.notify();
    }

    pub(crate) fn toggle_log_times(&mut self, cx: &mut Context<Self>) {
        if let Some(log) = &mut self.state.infra.docker.log {
            log.times = !log.times;
            self.docker.log_list.remeasure();
            cx.notify();
        }
    }

    pub(crate) fn follow_log(&mut self, cx: &mut Context<Self>) {
        self.docker.log_list.set_follow_mode(FollowMode::Tail);
        self.docker.log_list.scroll_to_end();
        cx.notify();
    }

    fn search_container_log(&mut self, query: &str, cx: &mut Context<Self>) {
        if let Some(log) = &mut self.state.infra.docker.log {
            log.search(query);
            self.docker.log_list.reset(log.shown_count());
            self.docker.log_list.scroll_to_end();
            cx.notify();
        }
    }

    /// Remembers to say how a change ends that goes on after the Hub has answered.
    pub(crate) fn docker_told(&mut self, action: &HubAction, level: ToastLevel) {
        let HubAction::Docker(action) = action else {
            return;
        };
        let DockerAction {
            verb,
            target,
            place,
        } = action;
        let docker = &mut self.state.infra.docker;
        if level != ToastLevel::Info {
            return;
        }
        if *verb == DockerVerb::UpdateContainer {
            docker.followed.push(ContainerKey {
                host: place.id.clone(),
                name: target.name.clone(),
            });
        } else {
            let failed = format!("Could not {} {target}.", action.label().to_lowercase());
            let words = StackWords {
                done: action.done_message(),
                failed,
            };
            let key = StackKey {
                place: place.id.clone(),
                name: target.name.clone(),
            };
            docker.followed_stacks.insert(key, words);
        }
    }

    /// Returns whether something on screen changed.
    pub(crate) fn docker_answered(
        &mut self,
        update: DockerUpdate,
        now: i64,
        cx: &mut Context<Self>,
    ) -> bool {
        match update {
            DockerUpdate::Container(id, answer) => {
                let shown = self.shown_container().as_ref() == Some(&id);
                shown && self.container_answered(answer)
            }
            DockerUpdate::Usage(id, usage) => {
                let shown = self.shown_container().as_ref() == Some(&id);
                let docker = &mut self.state.infra.docker;
                shown && docker.usage.replace(usage) != Some(usage)
            }
            DockerUpdate::Values(id, answer) => {
                let shown = self.shown_container().as_ref() == Some(&id);
                if shown {
                    let answer = answer.map_err(|failure| self.reason(&failure));
                    self.state.infra.docker.values = Some(answer);
                }
                shown
            }
            DockerUpdate::Networks { form, host, names } => {
                self.networks_answered(form, &host, names)
            }
            DockerUpdate::StackText(form, answer) => {
                let answer = answer.map_err(|failure| self.reason(&failure));
                self.stack_text_answered(form, answer, cx)
            }
            DockerUpdate::Submitted(form, answer) => {
                self.docker_form_answered(form, answer, cx);
                true
            }
            DockerUpdate::Changes(changes) => {
                let docker = &mut self.state.infra.docker;
                let is_new = docker.changes != changes;
                for change in docker.take_changes(changes) {
                    let level = match change.ok {
                        Some(true) => ToastLevel::Success,
                        _ => ToastLevel::Error,
                    };
                    self.notify_person(level, change.message, cx);
                }
                is_new
            }
            DockerUpdate::Stacks(Ok(list)) => {
                let docker = &mut self.state.infra.docker;
                let is_new = docker.stacks.as_ref() != Some(&Ok(list.clone()));
                for ended in docker.take_stacks(list) {
                    match ended {
                        Ok(message) => self.notify_person(ToastLevel::Success, message, cx),
                        Err(key) => {
                            self.send_docker(DockerCommand::HowItEnded(key));
                        }
                    }
                }
                is_new
            }
            DockerUpdate::Stacks(Err(failure)) => {
                let answer = Some(Err(self.reason(&failure)));
                replace(&mut self.state.infra.docker.stacks, answer)
            }
            DockerUpdate::Images(answer) => {
                let answer = Some(answer.map_err(|failure| self.reason(&failure)));
                replace(&mut self.state.infra.docker.images, answer)
            }
            DockerUpdate::Registries(answer) => {
                let answer = Some(answer.map_err(|failure| self.reason(&failure)));
                replace(&mut self.state.infra.docker.registries, answer)
            }
            DockerUpdate::Output(key, answer) => {
                let docker = &self.state.infra.docker;
                let shown = docker.selected_stack.as_ref() == Some(&key);
                shown && {
                    let answer = Some(answer.map_err(|failure| self.reason(&failure)));
                    replace(&mut self.state.infra.docker.output, answer)
                }
            }
            DockerUpdate::HowItEnded(key, answer) => {
                self.stack_ended(&key, answer.as_ref(), cx);
                true
            }
            DockerUpdate::LogOpened(id) => self.change_log(id, |log| log.state = LogState::Live),
            DockerUpdate::Lines {
                log,
                skipped,
                lines,
            } => {
                let list = self.docker.log_list.clone();
                self.change_log(log, |log| {
                    let change = log.push(skipped, lines);
                    list.splice(0..change.gone.min(list.item_count()), 0);
                    let end = list.item_count();
                    list.splice(end..end, log.shown_count().saturating_sub(end));
                })
            }
            DockerUpdate::LogEnded(id, reason) => {
                let reason = reason.unwrap_or_else(|| "The connection was lost.".to_owned());
                self.change_log(id, |log| log.state = LogState::Ended { reason, unix: now })
            }
        }
    }

    fn shown_container(&self) -> Option<String> {
        self.container_id(self.state.infra.docker.selected.as_ref()?)
    }

    fn container_answered(
        &mut self,
        answer: Result<Box<ContainerDetailRecord>, HubFailure>,
    ) -> bool {
        let answer = answer.map(|detail| *detail);
        let answer = Some(answer.map_err(|failure| self.reason(&failure)));
        replace(&mut self.state.infra.docker.detail, answer)
    }

    fn change_log(&mut self, id: u64, change: impl FnOnce(&mut LogView)) -> bool {
        let log = self.state.infra.docker.log.as_mut();
        let Some(log) = log.filter(|log| log.id == id) else {
            return false;
        };
        change(log);
        self.state.active_page == Page::Containers
    }

    fn stack_ended(
        &mut self,
        key: &StackKey,
        answer: Option<&StackAnswer>,
        cx: &mut Context<Self>,
    ) {
        if let Some((ok, message)) = self.state.infra.docker.told_how(key, answer) {
            let level = if ok {
                ToastLevel::Success
            } else {
                ToastLevel::Error
            };
            self.notify_person(level, message, cx);
        }
    }

    /// Docker hosts that can run a new container.
    pub(crate) fn docker_places(&self) -> Vec<Target> {
        let infra = &self.state.infra;
        let hosts = infra.container_hosts.iter();
        hosts
            .filter(|host| host.reachable && infra.docker_addresses.contains_key(&host.id))
            .map(|host| Target::new(&*host.id, &*host.name))
            .collect()
    }
}

fn replace<T: PartialEq>(slot: &mut T, new: T) -> bool {
    let is_new = *slot != new;
    *slot = new;
    is_new
}

/// The second of a time such as "2026-11-02T10:00:00.123456789Z".
fn second_of(time: &str) -> Option<i64> {
    time.parse::<jiff::Timestamp>()
        .ok()
        .map(|time| time.as_second())
}
