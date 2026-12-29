//! The Containers page: one container, its output, Compose stacks and images.

mod action;
mod form;
mod log;
mod registry;

use std::collections::BTreeMap;

use labtether_client_core::containers::{
    ContainerChange, ContainerDetailRecord, ImageList, ImageRecord, UsageRecord, VariableRecord,
};
use labtether_client_core::docker_registries::DockerRegistryRecord;
use labtether_client_core::stacks::{StackAnswer, StackList, StackRecord};

use crate::infra::ContainerItem;

pub use action::{DockerAction, DockerVerb};
pub use form::{
    ContainerForm, DockerField, DockerForm, DockerFormError, DockerRequest, OpenDockerForm,
    RemoveStackForm, StackForm,
};
pub use log::{LOG_TAILS, LogChange, LogLine, LogState, LogView};
pub use registry::{RegistryForm, RemoveRegistryForm};

/// The parts of the Containers page.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum DockerView {
    #[default]
    Containers,
    Stacks,
    Images,
}

/// A container keeps its host and name when an update gives it a new ID.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContainerKey {
    pub host: String,
    pub name: String,
}

impl ContainerKey {
    /// `None` when the Hub cannot reach the Docker API behind it.
    pub fn of(container: &ContainerItem) -> Option<Self> {
        Some(Self {
            host: container.controlled_by.clone()?,
            name: container.name.clone(),
        })
    }

    pub fn names(&self, container: &ContainerItem) -> bool {
        container.name == self.name && container.controlled_by.as_ref() == Some(&self.host)
    }
}

/// Two hosts can have a stack of the same name.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct StackKey {
    /// The device, or the name of the Docker host when no agent runs it.
    pub place: String,
    pub name: String,
}

impl StackKey {
    pub fn of(stack: &StackRecord) -> Self {
        let place = stack.device_id.as_ref().unwrap_or(&stack.host_name);
        Self {
            place: place.clone(),
            name: stack.name.clone(),
        }
    }
}

/// What to say about a stack when a change of it has ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StackWords {
    /// "Deployed web."
    pub done: String,
    /// "Could not deploy web." The reason follows.
    pub failed: String,
}

/// What the Hub said, or why it could not.
pub type Told<T> = Option<Result<T, String>>;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct DockerState {
    pub view: DockerView,
    pub selected: Option<ContainerKey>,
    pub detail: Told<ContainerDetailRecord>,
    pub usage: Option<UsageRecord>,
    /// The environment with its values, while a person looks at them.
    pub values: Told<Vec<VariableRecord>>,
    pub log: Option<LogView>,
    pub stacks: Told<StackList>,
    pub selected_stack: Option<StackKey>,
    /// What Compose wrote the last time for the chosen stack.
    pub output: Told<StackAnswer>,
    pub images: Told<ImageList>,
    pub unused_images_only: bool,
    pub registries: Told<Vec<DockerRegistryRecord>>,
    pub show_registries: bool,
    pub changes: Vec<ContainerChange>,
    /// Changes that were still going on when the Hub answered. The app says how they end.
    pub followed: Vec<ContainerKey>,
    pub followed_stacks: BTreeMap<StackKey, StackWords>,
    /// These have ended, and the Hub was asked how.
    pub asked_how: BTreeMap<StackKey, StackWords>,
}

impl DockerState {
    pub fn select(&mut self, key: Option<ContainerKey>) {
        if self.selected != key {
            self.selected = key;
            self.detail = None;
            self.usage = None;
            self.values = None;
        }
    }

    pub fn select_stack(&mut self, key: Option<StackKey>) {
        if self.selected_stack != key {
            self.selected_stack = key;
            self.output = None;
        }
    }

    pub fn stack(&self, key: &StackKey) -> Option<&StackRecord> {
        let list = self.stacks.as_ref()?.as_ref().ok()?;
        list.stacks.iter().find(|stack| StackKey::of(stack) == *key)
    }

    pub fn selected_stack(&self) -> Option<&StackRecord> {
        self.stack(self.selected_stack.as_ref()?)
    }

    /// Images in the order of the page.
    pub fn shown_images(&self) -> impl Iterator<Item = &ImageRecord> {
        let list = self.images.as_ref().and_then(|images| images.as_ref().ok());
        let images = list.map(|list| list.images.as_slice()).unwrap_or_default();
        images
            .iter()
            .filter(|image| !self.unused_images_only || image.used_by.is_empty())
    }

    /// Changes that go on now.
    pub fn running_changes(&self) -> impl Iterator<Item = &ContainerChange> {
        self.changes.iter().filter(|change| change.ok.is_none())
    }

    /// Takes the newest list and returns the changes that ended since a person was told that
    /// they go on.
    pub fn take_changes(&mut self, changes: Vec<ContainerChange>) -> Vec<ContainerChange> {
        let mut ended = Vec::new();
        self.followed.retain(|key| {
            let of_key = |change: &&ContainerChange| {
                change.connector_id == key.host && change.name == key.name
            };
            // The newest comes first.
            let newest = changes.iter().find(of_key);
            ended.extend(newest.filter(|change| change.ok.is_some()).cloned());
            newest.is_some_and(|change| change.ok.is_none())
        });
        self.changes = changes;
        ended
    }

    /// Takes the newest list. Followed stacks that work now come back as `Ok` with what to say.
    /// For the others the Hub has to be asked how it went, because a new stack that failed is
    /// gone, like one that was removed.
    pub fn take_stacks(&mut self, list: StackList) -> Vec<Result<String, StackKey>> {
        let mut ended = Vec::new();
        for (key, words) in std::mem::take(&mut self.followed_stacks) {
            let stack = list.stacks.iter().find(|stack| StackKey::of(stack) == key);
            let run = stack.and_then(|stack| stack.last_run.as_ref());
            let device_answers = list.devices.iter().any(|device| device.id == key.place);
            match run.map(|run| run.ok) {
                Some(Some(true)) => ended.push(Ok(words.done)),
                // While the device is away, nobody knows how it went.
                None if device_answers => {
                    self.asked_how.insert(key.clone(), words);
                    ended.push(Err(key));
                }
                Some(Some(false)) => {
                    self.asked_how.insert(key.clone(), words);
                    ended.push(Err(key));
                }
                Some(None) | None => {
                    self.followed_stacks.insert(key, words);
                }
            }
        }
        self.stacks = Some(Ok(list));
        ended
    }

    /// What to say when the Hub told how a stack ended that is not there any more or failed.
    /// Without a record of a failure, the stack was removed.
    pub fn told_how(
        &mut self,
        key: &StackKey,
        answer: Option<&StackAnswer>,
    ) -> Option<(bool, String)> {
        let words = self.asked_how.remove(key)?;
        Some(match answer {
            Some(answer) if answer.ok == Some(false) => {
                let reason = reason_in(&answer.output);
                (
                    false,
                    format!("{} {reason}", words.failed).trim_end().to_owned(),
                )
            }
            _ => (true, words.done),
        })
    }
}

/// Why Compose failed: its last line, and behind it what the agent did about it.
pub fn reason_in(output: &str) -> String {
    let lines: Vec<&str> = output.lines().map(str::trim).collect();
    let mut lines = lines.into_iter().rev().filter(|line| !line.is_empty());
    let last = lines.next().unwrap_or_default();
    let by_agent =
        last.starts_with("The stack is back") || last.starts_with("Nothing of the stack");
    match lines.next().filter(|_| by_agent) {
        Some(reason) => format!("{}. {last}", reason.trim_end_matches('.')),
        None => last.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use labtether_client_core::stacks::{StackDevice, StackRun};

    use super::*;

    /// Risk: the app says that a slow change worked while it still runs or its device is away,
    /// or never says how it ended.
    #[test]
    fn a_slow_change_is_reported_once_when_it_ends() {
        let mut state = DockerState::default();
        let change = |ok| ContainerChange {
            connector_id: "d1".to_owned(),
            name: "web".to_owned(),
            ok,
            ..ContainerChange::default()
        };
        state.followed.push(ContainerKey {
            host: "d1".to_owned(),
            name: "web".to_owned(),
        });
        let old = change(Some(true));
        let running = vec![change(None), old];
        assert!(state.take_changes(running).is_empty());
        assert_eq!(state.take_changes(vec![change(Some(false))]).len(), 1);
        assert!(state.take_changes(vec![change(Some(false))]).is_empty());

        let list = |ok: Option<Option<bool>>, online: bool| StackList {
            stacks: ok
                .into_iter()
                .map(|ok| StackRecord {
                    name: "web".to_owned(),
                    device_id: Some("nas".to_owned()),
                    last_run: Some(StackRun {
                        ok,
                        ..StackRun::default()
                    }),
                    ..StackRecord::default()
                })
                .collect(),
            devices: Vec::from_iter(online.then(|| StackDevice {
                id: "nas".to_owned(),
                name: "nas01".to_owned(),
            })),
            problems: Vec::new(),
        };
        let key = StackKey {
            place: "nas".to_owned(),
            name: "web".to_owned(),
        };
        let words = StackWords {
            done: "Deployed web.".to_owned(),
            failed: "Could not deploy web.".to_owned(),
        };
        state.followed_stacks.insert(key.clone(), words.clone());
        assert!(state.take_stacks(list(Some(None), true)).is_empty());
        assert!(state.take_stacks(list(None, false)).is_empty());
        let ended = state.take_stacks(list(Some(Some(true)), true));
        assert_eq!(ended, [Ok("Deployed web.".to_owned())]);
        assert!(state.take_stacks(list(None, true)).is_empty());

        // A new stack that failed is gone from the list.
        state.followed_stacks.insert(key.clone(), words);
        assert_eq!(state.take_stacks(list(None, true)), [Err(key.clone())]);
        let answer = StackAnswer {
            ok: Some(false),
            output: "Pulling\nmanifest unknown\nNothing of the stack is left.\n".to_owned(),
        };
        let told = state.told_how(&key, Some(&answer));
        let told = told.expect("somebody waits for it");
        assert_eq!(
            told,
            (
                false,
                "Could not deploy web. manifest unknown. Nothing of the stack is left.".to_owned()
            )
        );
    }
}
