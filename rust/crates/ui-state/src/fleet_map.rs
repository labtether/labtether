//! The map of the Topology page: every host with its guests, and the links between them.

use crate::topology::{Relation, Topology, TreeRow};

/// A device that runs on no other, and everything that runs on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cluster {
    /// Place of the host in the tree. Its guests follow it there.
    pub row: usize,
    pub guests: usize,
}

/// A link between two devices of different clusters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MapLink {
    /// Places of the clusters, the first one in the map first.
    pub clusters: [usize; 2],
    /// Places of the devices in the list of devices.
    pub nodes: [usize; 2],
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FleetMap {
    /// The ones with guests first, because they are the highest.
    pub clusters: Vec<Cluster>,
    pub links: Vec<MapLink>,
}

impl FleetMap {
    /// `place_of` is the place of a device in the list of devices.
    pub(crate) fn new(
        topology: &Topology,
        tree: &[TreeRow],
        place_of: impl Fn(&str) -> Option<usize>,
    ) -> Self {
        let mut clusters: Vec<Cluster> = Vec::new();
        for (row, place) in tree.iter().enumerate() {
            match clusters.last_mut() {
                Some(cluster) if place.depth > 0 => cluster.guests += 1,
                _ => clusters.push(Cluster { row, guests: 0 }),
            }
        }
        clusters.sort_by_key(|cluster| cluster.guests == 0);
        let mut cluster_of = vec![0; tree.len()];
        for (index, cluster) in clusters.iter().enumerate() {
            for place in &tree[cluster.row..=cluster.row + cluster.guests] {
                if let Some(slot) = cluster_of.get_mut(place.node) {
                    *slot = index;
                }
            }
        }
        let links = topology
            .edges()
            .iter()
            .filter(|edge| edge.relation != Relation::HostedOn)
            .filter_map(|edge| {
                let nodes = [place_of(&edge.source_id)?, place_of(&edge.target_id)?];
                let mut clusters = nodes.map(|node| cluster_of.get(node).copied().unwrap_or(0));
                clusters.sort_unstable();
                (clusters[0] != clusters[1]).then_some(MapLink { clusters, nodes })
            })
            .collect();
        Self { clusters, links }
    }
}

#[cfg(test)]
mod tests {
    use crate::{DesktopState, NodeSummary, Relation, Topology, TopologyEdge};

    /// Risk: the map joins the wrong devices, or leaves out one that runs on no other.
    #[test]
    fn hosts_stand_first_and_links_join_the_hosts_of_their_devices() {
        let node = |id: &str| NodeSummary {
            asset_id: id.to_owned(),
            name: id.to_owned(),
            status: "online".to_owned(),
            platform: String::new(),
            capabilities: Vec::new(),
            last_seen_unix: 0,
        };
        let edge = |source: &str, relation, target: &str| TopologyEdge {
            id: format!("{source}-{target}"),
            source_id: source.to_owned(),
            target_id: target.to_owned(),
            relation,
            is_read_only: false,
        };
        let mut state = DesktopState::default();
        state.set_nodes(["nas01", "pve01", "vm01", "vm02"].map(node).into());
        state.set_topology(Topology::new(vec![
            edge("vm01", Relation::HostedOn, "pve01"),
            edge("vm02", Relation::HostedOn, "pve01"),
            edge("vm02", Relation::DependsOn, "nas01"),
            edge("vm02", Relation::DependsOn, "vm01"),
        ]));
        let map = state.infra.map();
        let name = |row: usize| &*state.nodes[state.infra.tree()[row].node].name;
        let clusters: Vec<_> = map
            .clusters
            .iter()
            .map(|cluster| (name(cluster.row), cluster.guests))
            .collect();
        assert_eq!(clusters, [("pve01", 2), ("nas01", 0)]);
        let links: Vec<_> = map.links.iter().map(|link| link.clusters).collect();
        assert_eq!(links, [[0, 1]]);
    }
}
