//! Stack discovery from Docker Engine container labels and managed stack folders.

use labtether_protocol::{DeviceStack, DeviceStackContainer, StackRefusal, StackReply};

use super::super::compose::{self, PROJECT_LABEL};
use super::super::compose_deploy::same_compose_dir;
use super::super::engine::block_on_once;
use super::super::inventory::container_name;
use super::super::raw;
use super::{HubStacks, MAX_CONTAINERS, MAX_FIELD, MAX_STACKS, refused};

/// Who made a stack with a name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Known {
    No,
    Own,
    Foreign,
}

impl HubStacks {
    pub(super) fn containers(&self) -> Result<Vec<raw::Container>, StackReply> {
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

    pub(super) fn list(&self) -> Result<StackReply, StackReply> {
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
                stack.has_env = self.files.has_env(&stack.name);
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
    pub(super) fn is_own(&self, name: &str, rows: &[raw::Container]) -> bool {
        let Some(folder) = self.files.folder_of(name) else {
            return false;
        };
        let mut rows = rows
            .iter()
            .filter(|row| row.labels.get(PROJECT_LABEL).is_some_and(|it| it == name));
        rows.all(|row| {
            let (selection, _) = compose::from_labels(&row.labels);
            same_compose_dir(&selection.dir, &folder)
        })
    }

    pub(super) fn known(&self, name: &str) -> Result<Known, StackReply> {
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
}

fn short(text: &str, most: usize) -> String {
    text.chars().take(most).collect()
}
