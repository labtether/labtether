//! Lists to choose a device, a group or a saved action from.

use super::{Field, FieldSpec, spec};
use crate::DesktopState;
use crate::logs::contains_ignoring_case;

/// The place in a form that a list fills.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Slot {
    /// The device or group of a step.
    Step(u16),
    /// The devices and groups of a schedule.
    Targets,
    /// The saved action of a schedule.
    Action,
    Device,
    /// The other end of a link.
    OtherDevice,
}

impl Slot {
    pub const fn takes_many(self) -> bool {
        matches!(self, Self::Targets)
    }

    const fn takes_groups(self) -> bool {
        matches!(self, Self::Targets | Self::Step(_))
    }

    pub(super) const fn search(self) -> FieldSpec {
        let label = match self {
            Self::Action => "Find an action",
            Self::Step(_) | Self::Targets => "Find a device or group",
            Self::Device | Self::OtherDevice => "Find a device",
        };
        spec(Field::Find, label, label)
    }
}

/// A row of such a list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Choice {
    /// Empty for every device.
    pub id: String,
    pub name: String,
    /// "Group" for a group, so that it is not taken for a device.
    pub detail: &'static str,
}

/// `every` adds a row for every device.
pub(super) fn choices(state: &DesktopState, slot: Slot, every: bool, query: &str) -> Vec<Choice> {
    let choice = |id: &str, name: &str, detail| Choice {
        id: id.to_owned(),
        name: name.to_owned(),
        detail,
    };
    let query = query.trim();
    let wanted = |name: &str, id: &str| {
        query.is_empty() || contains_ignoring_case(name, query) || contains_ignoring_case(id, query)
    };
    if slot == Slot::Action {
        let actions = state.automation.actions.iter();
        let wanted = actions.filter(|action| wanted(&action.name, ""));
        return wanted.map(|it| choice(&it.id, &it.name, "")).collect();
    }
    let every = (every && query.is_empty()).then(|| choice("", "Every device", ""));
    let groups = state.infra.groups.iter().filter(|_| slot.takes_groups());
    let groups = groups.filter(|group| wanted(&group.name, ""));
    let groups = groups.map(|group| choice(&group.id, &group.name, "Group"));
    let devices = state.nodes.iter().map(|node| {
        let id = node.asset_id.as_str();
        (id, state.device_name(id))
    });
    let mut devices: Vec<Choice> = devices
        .filter(|(id, name)| wanted(name, id))
        .map(|(id, name)| choice(id, name, ""))
        .collect();
    // The Devices page puts problems first. Here a person looks for a name.
    devices.sort_by(|a, b| (&a.name, &a.id).cmp(&(&b.name, &b.id)));
    every.into_iter().chain(groups).chain(devices).collect()
}
