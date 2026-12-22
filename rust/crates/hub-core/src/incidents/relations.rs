//! Which devices belong together: they share a group, or one is connected to the other.

use std::collections::{BTreeSet, HashMap, HashSet};

/// Built anew for every look, so it always follows the groups and the topology.
#[derive(Debug, Clone, Default)]
pub struct Relations {
    names: Vec<String>,
    /// Places in `names` by device.
    groups_of: HashMap<String, BTreeSet<usize>>,
    /// Both directions of every connection.
    connected: HashMap<String, HashSet<String>>,
}

impl Relations {
    pub fn add_group<'a>(&mut self, name: &str, members: impl IntoIterator<Item = &'a String>) {
        let place = self.names.len();
        self.names.push(name.to_owned());
        for member in members {
            let groups = self.groups_of.entry(member.clone()).or_default();
            groups.insert(place);
        }
    }

    /// Any connection of the topology counts.
    pub fn add_connection(&mut self, one: &str, other: &str) {
        for (from, to) in [(one, other), (other, one)] {
            let connected = self.connected.entry(from.to_owned()).or_default();
            connected.insert(to.to_owned());
        }
    }

    pub fn are_related(&self, one: &str, other: &str) -> bool {
        one == other
            || self.neighbours(one).any(|known| known == other)
            || self.groups(one).any(|group| {
                let groups = self.groups_of.get(other);
                groups.is_some_and(|groups| groups.contains(&group))
            })
    }

    pub(super) fn groups(&self, asset_id: &str) -> impl Iterator<Item = usize> {
        self.groups_of.get(asset_id).into_iter().flatten().copied()
    }

    pub(super) fn neighbours(&self, asset_id: &str) -> impl Iterator<Item = &String> {
        self.connected.get(asset_id).into_iter().flatten()
    }

    /// The name of a group that holds all these devices.
    pub(super) fn shared_group(&self, devices: &[String]) -> Option<&str> {
        let (first, rest) = devices.split_first()?;
        let place = self.groups(first).find(|place| {
            rest.iter()
                .all(|device| self.groups(device).any(|group| group == *place))
        })?;
        Some(&self.names[place])
    }
}
