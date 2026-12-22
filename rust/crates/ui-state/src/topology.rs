//! How devices depend on each other.

use std::collections::{BTreeSet, HashMap, HashSet};

use labtether_client_core::hub_records::NodeRecord;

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

/// A row of the Topology page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TreeRow {
    /// How many hosts it stands below.
    pub depth: usize,
    /// Place of the device in the list of devices.
    pub node: usize,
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

    /// Every device once, each one below the device it runs on.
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
        // The second round takes what is left: devices that run on each other in a circle.
        let roots = (0..nodes.len()).filter(|index| !hosts.contains_key(index));
        for root in roots.chain(0..nodes.len()) {
            let mut open = vec![TreeRow {
                depth: 0,
                node: root,
            }];
            while let Some(row) = open.pop() {
                if !placed.insert(row.node) {
                    continue;
                }
                rows.push(row);
                let below = guests.get(&row.node).into_iter().flatten();
                open.extend(below.map(|&node| TreeRow {
                    depth: row.depth + 1,
                    node,
                }));
            }
        }
        rows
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
