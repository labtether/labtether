//! The devices of the fleet in the state of the app: what the Devices page shows, and who runs
//! on whom.

use crate::{
    DesktopState, DeviceStatus, DeviceView, FleetCounts, FleetMap, ListFilter, NodeRecord,
    RowFilter, Topology, TreeRow, logs, places, sort_devices,
};

/// Which devices the Devices page shows.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DeviceFilter {
    pub list: ListFilter,
    /// Text that the name, ID or platform must hold.
    pub query: String,
}

impl RowFilter<NodeRecord> for DeviceFilter {
    fn shows(&self, node: &NodeRecord) -> bool {
        let query = self.query.trim();
        (self.list == ListFilter::All
            || DeviceStatus::parse(&node.status).is_problem()
            || !node.breaches.is_empty())
            && (query.is_empty()
                || [&node.name, &node.asset_id, &node.platform]
                    .into_iter()
                    .any(|text| logs::contains_ignoring_case(text, query)))
    }
}

impl DesktopState {
    pub fn set_nodes(&mut self, nodes: Vec<impl Into<NodeRecord>>) {
        let mut nodes: Vec<NodeRecord> = nodes.into_iter().map(Into::into).collect();
        sort_devices(&mut nodes);
        self.device_places = places(nodes.iter().map(|node| &node.asset_id));
        for slot in [
            &mut self.selected_asset_id,
            &mut self.infra.selected_topology_node_id,
        ] {
            if slot
                .as_ref()
                .is_some_and(|id| !self.device_places.contains_key(id))
            {
                *slot = None;
            }
        }
        let gone = |view: &DeviceView| !self.device_places.contains_key(&view.asset_id);
        if self.device_view.as_ref().is_some_and(gone) {
            self.device_view = None;
        }
        self.counts = FleetCounts {
            total: nodes.len(),
            active_alerts: self.counts.active_alerts,
            ..FleetCounts::default()
        };
        for node in &nodes {
            match DeviceStatus::parse(&node.status) {
                DeviceStatus::Online => self.counts.online += 1,
                DeviceStatus::Degraded => self.counts.degraded += 1,
                DeviceStatus::Offline => self.counts.offline += 1,
                DeviceStatus::Unknown => self.counts.unknown += 1,
                DeviceStatus::Stopped => self.counts.stopped += 1,
            }
        }
        self.nodes.set_items(nodes);
        self.draw_map();
    }

    pub fn set_topology(&mut self, topology: Topology) {
        self.infra.topology = topology;
        self.draw_map();
    }

    /// Who runs on whom, for the Devices and the Topology page.
    fn draw_map(&mut self) {
        self.infra.tree = self.infra.topology.tree(&self.nodes);
        self.infra.map = FleetMap::new(&self.infra.topology, &self.infra.tree, |id| {
            self.device_places.get(id).copied()
        });
    }

    /// Whether the Devices page shows every device, so that guests can stand below their host.
    pub fn shows_all_devices(&self) -> bool {
        let filter = self.nodes.filter();
        filter.list == ListFilter::All && filter.query.trim().is_empty()
    }

    /// Row `index` of the Devices page. Without a place in the tree the devices are a plain list.
    pub fn device_at(&self, index: usize) -> Option<(Option<&TreeRow>, &NodeRecord)> {
        if !self.shows_all_devices() {
            return Some((None, self.nodes.shown_at(index)?));
        }
        let row = self.infra.tree.get(index)?;
        Some((Some(row), self.nodes.get(row.node)?))
    }

    pub fn filter_devices(&mut self, list: ListFilter) {
        let query = self.nodes.filter().query.clone();
        self.nodes.set_filter(DeviceFilter { list, query });
    }

    pub fn search_devices(&mut self, query: impl Into<String>) {
        let (list, query) = (self.nodes.filter().list, query.into());
        self.nodes.set_filter(DeviceFilter { list, query });
    }

    pub fn node(&self, asset_id: &str) -> Option<&NodeRecord> {
        self.nodes.get(*self.device_places.get(asset_id)?)
    }

    /// The name of a device, or its ID when the Hub does not list it.
    pub fn device_name<'a>(&'a self, asset_id: &'a str) -> &'a str {
        self.node(asset_id)
            .map(|node| node.name.trim())
            .filter(|name| !name.is_empty())
            .unwrap_or(asset_id)
    }

    /// The name of a device or a group, or the ID when the Hub does not list it.
    pub fn target_name<'a>(&'a self, id: &'a str) -> &'a str {
        let mut groups = self.infra.groups.iter();
        match groups.find(|group| group.id == id) {
            Some(group) => &group.name,
            None => self.device_name(id),
        }
    }

    pub fn selected_node(&self) -> Option<&NodeRecord> {
        self.node(self.selected_asset_id.as_deref()?)
    }

    pub fn select_node(&mut self, asset_id: Option<String>) {
        self.selected_asset_id = asset_id
            .map(|id| id.trim().to_owned())
            .filter(|id| !id.is_empty());
    }
}
