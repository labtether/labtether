//! How devices depend on each other.

use std::collections::{BTreeSet, HashMap, HashSet};

use labtether_client_core::hub_records::NodeRecord;

use crate::status::DeviceStatus;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Relation {
    DependsOn,
    HostedOn,
    ConnectsTo,
    ReplicatesTo,
    Other,
}

impl Relation {
    /// The ones that a person can choose.
    pub const CHOICES: [Self; 4] = [
        Self::HostedOn,
        Self::DependsOn,
        Self::ConnectsTo,
        Self::ReplicatesTo,
    ];

    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "depends_on" => Self::DependsOn,
            "hosted_on" => Self::HostedOn,
            "connects_to" => Self::ConnectsTo,
            "replicates_to" => Self::ReplicatesTo,
            _ => Self::Other,
        }
    }

    /// The Hub's word.
    pub const fn slug(self) -> &'static str {
        match self {
            Self::DependsOn => "depends_on",
            Self::HostedOn => "hosted_on",
            Self::ReplicatesTo => "replicates_to",
            Self::ConnectsTo | Self::Other => "connects_to",
        }
    }

    /// Reads as a sentence with the other device after it, seen from the source.
    pub const fn source_word(self) -> &'static str {
        match self {
            Self::DependsOn => "Depends on",
            Self::HostedOn => "Runs on",
            Self::ConnectsTo => "Connected to",
            Self::ReplicatesTo => "Replicates to",
            Self::Other => "Linked to",
        }
    }

    /// The same relation, seen from the target.
    const fn target_word(self) -> &'static str {
        match self {
            Self::DependsOn => "Needed by",
            Self::HostedOn => "Hosts",
            Self::ConnectsTo => "Connected to",
            Self::ReplicatesTo => "Replica of",
            Self::Other => "Linked to",
        }
    }

    /// A device that depends on another, or runs on it, stops when that other one stops.
    const fn target_carries_source(self) -> bool {
        matches!(self, Self::DependsOn | Self::HostedOn)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TopologyEdge {
    /// The Hub's ID of the link itself.
    pub id: String,
    pub source_id: String,
    pub target_id: String,
    pub relation: Relation,
    /// The Hub read it from a hypervisor, so nobody changes it here.
    pub is_read_only: bool,
}

/// One relation of a device, in words.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Link<'a> {
    pub edge_id: &'a str,
    pub word: &'static str,
    pub other_id: &'a str,
}

/// A device and its place below its host.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TreeRow {
    /// How many hosts it stands below.
    pub depth: usize,
    /// Place of the device in the list of devices.
    pub node: usize,
    /// How many devices run on it.
    pub guests: usize,
    /// No other guest of the same host follows.
    pub is_last: bool,
    /// Bit `n` is set while a guest at depth `n + 1` still follows further down.
    pub rails: u32,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Topology {
    edges: Vec<TopologyEdge>,
}

impl Topology {
    pub fn new(mut edges: Vec<TopologyEdge>) -> Self {
        edges.sort_by(|a, b| (&a.source_id, &a.target_id).cmp(&(&b.source_id, &b.target_id)));
        Self { edges }
    }

    pub fn is_empty(&self) -> bool {
        self.edges.is_empty()
    }

    pub fn edge(&self, id: &str) -> Option<&TopologyEdge> {
        self.edges.iter().find(|edge| edge.id == id)
    }

    pub fn edges(&self) -> &[TopologyEdge] {
        &self.edges
    }

    pub fn links_of(&self, id: &str) -> Vec<Link<'_>> {
        self.edges
            .iter()
            .filter_map(|edge| {
                if edge.source_id == id {
                    Some(Link {
                        edge_id: &edge.id,
                        word: edge.relation.source_word(),
                        other_id: &edge.target_id,
                    })
                } else if edge.target_id == id {
                    Some(Link {
                        edge_id: &edge.id,
                        word: edge.relation.target_word(),
                        other_id: &edge.source_id,
                    })
                } else {
                    None
                }
            })
            .collect()
    }

    /// Every device once, each one below the device it runs on. A host with a problem, or with a
    /// guest that has one, comes first.
    pub fn tree(&self, nodes: &[NodeRecord]) -> Vec<TreeRow> {
        let places: HashMap<&str, usize> = nodes
            .iter()
            .enumerate()
            .map(|(index, node)| (node.asset_id.as_str(), index))
            .collect();
        let mut hosts = HashMap::new();
        for edge in &self.edges {
            if edge.relation == Relation::HostedOn
                && let Some(&guest) = places.get(edge.source_id.as_str())
                && let Some(&host) = places.get(edge.target_id.as_str())
            {
                hosts.entry(guest).or_insert(host);
            }
        }
        let mut guests: HashMap<usize, Vec<usize>> = HashMap::new();
        for index in (0..nodes.len()).rev() {
            if let Some(&host) = hosts.get(&index) {
                guests.entry(host).or_default().push(index);
            }
        }
        let mut placed = HashSet::new();
        let mut rows = Vec::with_capacity(nodes.len());
        let mut urgent = Vec::new();
        // The second round takes what is left: devices that run on each other in a circle.
        let roots = (0..nodes.len()).filter(|index| !hosts.contains_key(index));
        for root in roots.chain(0..nodes.len()) {
            let first = rows.len();
            let mut has_problem = false;
            let mut open = vec![TreeRow {
                depth: 0,
                node: root,
                guests: 0,
                is_last: true,
                rails: 0,
            }];
            while let Some(mut row) = open.pop() {
                if !placed.insert(row.node) {
                    continue;
                }
                let below = guests.get(&row.node).map_or(&[][..], Vec::as_slice);
                row.guests = below.len();
                has_problem |= DeviceStatus::parse(&nodes[row.node].status).is_problem();
                let follows = row.depth > 0 && !row.is_last;
                let rails = row.rails | u32::from(follows) << (row.depth.saturating_sub(1)).min(31);
                // The list is the wrong way round, so the last guest stands first in it.
                open.extend(below.iter().enumerate().map(|(place, &node)| TreeRow {
                    depth: row.depth + 1,
                    node,
                    guests: 0,
                    is_last: place == 0,
                    rails,
                }));
                rows.push(row);
            }
            if has_problem {
                urgent.extend(rows.drain(first..));
            }
        }
        urgent.append(&mut rows);
        urgent
    }

    /// Every device that is affected, directly or not, when `id` is offline.
    pub fn affected_by(&self, id: &str) -> BTreeSet<&str> {
        let mut carried: HashMap<&str, Vec<&str>> = HashMap::new();
        for edge in &self.edges {
            if edge.relation.target_carries_source() {
                carried
                    .entry(&edge.target_id)
                    .or_default()
                    .push(&edge.source_id);
            }
        }
        let mut affected = BTreeSet::new();
        let mut open = vec![id];
        while let Some(current) = open.pop() {
            for &other in carried.get(current).into_iter().flatten() {
                if other != id && affected.insert(other) {
                    open.push(other);
                }
            }
        }
        affected
    }
}

#[cfg(test)]
mod tests {
    use labtether_client_core::NodeSummary;
    use labtether_client_core::hub_records::NodeRecord;

    use super::{Relation, Topology, TopologyEdge};

    fn edge(source: &str, relation: Relation, target: &str) -> TopologyEdge {
        TopologyEdge {
            id: format!("{source}-{target}"),
            source_id: source.to_owned(),
            target_id: target.to_owned(),
            relation,
            is_read_only: false,
        }
    }

    /// Risk: the page says that a machine is unaffected when its host goes offline, or that
    /// the host is affected by its guest, or it never returns on a loop of relations.
    #[test]
    fn impact_flows_from_a_host_to_what_runs_on_it() {
        let topology = Topology::new(vec![
            edge("docker01", Relation::HostedOn, "pve01"),
            edge("app01", Relation::DependsOn, "docker01"),
            edge("docker01", Relation::DependsOn, "app01"),
            edge("pve01", Relation::ConnectsTo, "gateway"),
        ]);
        let affected: Vec<_> = topology.affected_by("pve01").into_iter().collect();
        assert_eq!(affected, ["app01", "docker01"]);
        assert!(topology.affected_by("gateway").is_empty());
        let words: Vec<_> = topology
            .links_of("pve01")
            .iter()
            .map(|l| (l.word, l.other_id))
            .collect();
        assert_eq!(words, [("Hosts", "docker01"), ("Connected to", "gateway")]);
    }

    /// Risk: a guest that is offline stands at the end of a long list below its healthy host, or
    /// the lines of the tree join a guest to the wrong host.
    #[test]
    fn hosts_with_a_problem_come_first_and_lines_end_at_the_last_guest() {
        let node = |id: &str, status: &str| {
            NodeRecord::from(NodeSummary {
                asset_id: id.to_owned(),
                name: id.to_owned(),
                status: status.to_owned(),
                platform: String::new(),
                capabilities: Vec::new(),
                last_seen_unix: 0,
            })
        };
        let nodes = [
            node("vm02", "offline"),
            node("app", "online"),
            node("nas01", "online"),
            node("pve01", "online"),
            node("vm01", "online"),
        ];
        let topology = Topology::new(vec![
            edge("vm01", Relation::HostedOn, "pve01"),
            edge("vm02", Relation::HostedOn, "pve01"),
            edge("app", Relation::HostedOn, "vm02"),
        ]);
        let rows: Vec<_> = topology
            .tree(&nodes)
            .iter()
            .map(|row| (&*nodes[row.node].name, row.guests, row.is_last, row.rails))
            .collect();
        assert_eq!(
            rows,
            [
                ("pve01", 2, true, 0),
                ("vm02", 1, false, 0),
                ("app", 0, true, 1),
                ("vm01", 0, true, 0),
                ("nas01", 0, true, 0),
            ]
        );
    }

    /// Risk: a device is missing from the page because its host is not listed, or because two
    /// devices claim to run on each other.
    #[test]
    fn the_tree_holds_every_device_once() {
        let nodes: Vec<NodeRecord> = ["a", "b", "docker01", "lost", "pve01"]
            .map(|id| NodeSummary {
                asset_id: id.to_owned(),
                name: id.to_owned(),
                status: "online".to_owned(),
                platform: String::new(),
                capabilities: Vec::new(),
                last_seen_unix: 0,
            })
            .map(NodeRecord::from)
            .into();
        let topology = Topology::new(vec![
            edge("docker01", Relation::HostedOn, "pve01"),
            edge("lost", Relation::HostedOn, "gone"),
            edge("a", Relation::HostedOn, "b"),
            edge("b", Relation::HostedOn, "a"),
        ]);
        let rows: Vec<_> = topology
            .tree(&nodes)
            .iter()
            .map(|row| (row.depth, nodes[row.node].name.as_str()))
            .collect();
        assert_eq!(
            rows,
            [
                (0, "lost"),
                (0, "pve01"),
                (1, "docker01"),
                (0, "a"),
                (1, "b")
            ]
        );
    }
}
