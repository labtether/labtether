//! Services, containers, groups and the relations between devices.

use std::collections::BTreeMap;

use labtether_client_core::connections::StorageVolume;

use crate::docker::DockerState;
use crate::fleet_map::FleetMap;
use crate::hub_action::GroupWindowKind;
use crate::logs::contains_ignoring_case;
use crate::rows::{RowFilter, Rows};
use crate::status::{ContainerStatus, HealthStatus};
use crate::topology::{Topology, TreeRow};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ServiceItem {
    pub id: String,
    pub name: String,
    pub category: String,
    pub host_id: String,
    pub host_name: String,
    pub status: HealthStatus,
    /// Address to open in a browser.
    pub url: Option<String>,
    /// When a health check of this address had its newest result.
    pub checked_unix: Option<i64>,
    /// Goes back to the Hub with a change.
    pub version: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ContainerItem {
    pub id: String,
    pub name: String,
    pub host_id: String,
    pub host_name: String,
    pub image: String,
    pub status: ContainerStatus,
    /// Docker's own words, such as "Up 10 days".
    pub detail: String,
    pub ports: Vec<String>,
    /// The Docker host that can start, stop and restart it. `None` when the Hub cannot.
    pub controlled_by: Option<String>,
}

/// A Docker host, or a Portainer server, that the Hub asks for containers.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ContainerHostItem {
    pub id: String,
    pub name: String,
    pub reachable: bool,
    pub container_count: Option<usize>,
    pub error: Option<String>,
}

/// A time in which alerts of a group are silenced, or in which nothing runs on it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupWindow {
    pub id: String,
    pub kind: GroupWindowKind,
    pub start_unix: i64,
    pub end_unix: i64,
}

/// Alerts of a device are silenced until `ends_unix`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SilenceItem {
    pub id: String,
    pub asset_id: String,
    pub ends_unix: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GroupItem {
    pub id: String,
    pub name: String,
    pub description: String,
    pub member_ids: Vec<String>,
    pub windows: Vec<GroupWindow>,
    /// Goes back to the Hub with a change.
    pub version: String,
}

impl GroupItem {
    /// The window that is open now. Of several, the one that ends last.
    pub fn open_window(&self, kind: GroupWindowKind, now_unix: i64) -> Option<&GroupWindow> {
        self.windows
            .iter()
            .filter(|window| window.kind == kind)
            .filter(|window| window.start_unix <= now_unix && now_unix < window.end_unix)
            .max_by_key(|window| window.end_unix)
    }
}

/// Which rows a list shows.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ListFilter {
    #[default]
    All,
    /// Only the rows that may need a person, or for containers the running ones.
    Narrow,
}

/// Which services the Services page shows.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ServiceFilter {
    pub list: ListFilter,
    /// Text that the name, device or address must hold.
    pub query: String,
}

impl RowFilter<ServiceItem> for ServiceFilter {
    fn shows(&self, service: &ServiceItem) -> bool {
        let query = self.query.trim();
        let url = service.url.as_deref().unwrap_or_default();
        (self.list == ListFilter::All || service.status.is_problem())
            && (query.is_empty()
                || [&service.name, &service.host_name, url]
                    .into_iter()
                    .any(|text| contains_ignoring_case(text, query)))
    }
}

impl RowFilter<ContainerItem> for ListFilter {
    fn shows(&self, container: &ContainerItem) -> bool {
        *self == Self::All || container.status == ContainerStatus::Running
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct InfraState {
    pub topology: Topology,
    /// Every device below its host. `DesktopState` keeps it in step, and the map with it.
    pub(crate) tree: Vec<TreeRow>,
    pub(crate) map: FleetMap,
    pub selected_topology_node_id: Option<String>,
    pub services: Rows<ServiceItem, ServiceFilter>,
    pub selected_service_id: Option<String>,
    pub containers: Rows<ContainerItem, ListFilter>,
    pub container_hosts: Vec<ContainerHostItem>,
    /// Addresses of the Docker hosts that were added in LabTether, by ID. Only these can be
    /// tested and removed here.
    pub docker_addresses: BTreeMap<String, String>,
    /// Whether the Containers page shows its hosts beside the list.
    pub show_container_hosts: bool,
    /// The rest of the Containers page.
    pub docker: DockerState,
    pub silences: Vec<SilenceItem>,
    /// Pools, datastores and other storage of the devices.
    pub volumes: Vec<StorageVolume>,
    pub groups: Vec<GroupItem>,
    pub selected_group_id: Option<String>,
}

impl InfraState {
    /// Problems first, then by name.
    pub fn set_services(&mut self, mut services: Vec<ServiceItem>) {
        services.sort_by(|a, b| {
            (service_rank(a.status), &a.name, &a.host_name, &a.id).cmp(&(
                service_rank(b.status),
                &b.name,
                &b.host_name,
                &b.id,
            ))
        });
        keep_if_listed(&mut self.selected_service_id, |id| {
            services.iter().any(|service| service.id == id)
        });
        self.services.set_items(services);
    }

    pub fn filter_services(&mut self, list: ListFilter) {
        let query = self.services.filter().query.clone();
        self.services.set_filter(ServiceFilter { list, query });
    }

    pub fn search_services(&mut self, query: impl Into<String>) {
        let (list, query) = (self.services.filter().list, query.into());
        self.services.set_filter(ServiceFilter { list, query });
    }

    pub fn selected_service(&self) -> Option<&ServiceItem> {
        let id = self.selected_service_id.as_deref()?;
        self.services.iter().find(|service| service.id == id)
    }

    pub fn set_containers(&mut self, mut containers: Vec<ContainerItem>) {
        containers.sort_by(|a, b| {
            (a.status, &a.name, &a.host_name, &a.id).cmp(&(b.status, &b.name, &b.host_name, &b.id))
        });
        self.containers.set_items(containers);
    }

    pub fn set_container_hosts(&mut self, mut hosts: Vec<ContainerHostItem>) {
        hosts.sort_by(|a, b| (&a.name, &a.id).cmp(&(&b.name, &b.id)));
        self.container_hosts = hosts;
    }

    /// The silence of a device that lasts longest.
    pub fn silence_of(&self, asset_id: &str, now_unix: i64) -> Option<&SilenceItem> {
        self.silences
            .iter()
            .filter(|silence| silence.asset_id == asset_id && silence.ends_unix > now_unix)
            .max_by_key(|silence| silence.ends_unix)
    }

    /// Every device once, each one below the device it runs on.
    pub fn tree(&self) -> &[TreeRow] {
        &self.tree
    }

    pub fn map(&self) -> &FleetMap {
        &self.map
    }

    pub fn set_groups(&mut self, mut groups: Vec<GroupItem>) {
        groups.sort_by(|a, b| (&a.name, &a.id).cmp(&(&b.name, &b.id)));
        keep_if_listed(&mut self.selected_group_id, |id| {
            groups.iter().any(|group| group.id == id)
        });
        self.groups = groups;
    }

    pub fn selected_group(&self) -> Option<&GroupItem> {
        let id = self.selected_group_id.as_deref()?;
        self.groups.iter().find(|group| group.id == id)
    }
}

/// Only Down and Degraded move up. Everything else stays in name order.
const fn service_rank(status: HealthStatus) -> u8 {
    match status {
        HealthStatus::Down => 0,
        HealthStatus::Degraded => 1,
        _ => 2,
    }
}

/// Clears a selection whose item is gone.
fn keep_if_listed(slot: &mut Option<String>, listed: impl Fn(&str) -> bool) {
    if slot.as_deref().is_some_and(|id| !listed(id)) {
        *slot = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Risk: a group claims to be silenced after the window has ended, or before it starts.
    #[test]
    fn only_an_open_window_counts() {
        let window = |start_unix, end_unix| GroupWindow {
            id: format!("w{end_unix}"),
            kind: GroupWindowKind::Silence,
            start_unix,
            end_unix,
        };
        let group = GroupItem {
            windows: vec![window(10, 20), window(12, 30), window(40, 50)],
            ..GroupItem::default()
        };
        let until = |now| {
            let open = group.open_window(GroupWindowKind::Silence, now);
            open.map(|window| window.end_unix)
        };
        assert_eq!([until(9), until(15), until(30)], [None, Some(30), None]);
        assert_eq!(group.open_window(GroupWindowKind::Maintenance, 15), None);
    }

    fn service(id: &str, name: &str, status: HealthStatus) -> ServiceItem {
        ServiceItem {
            id: id.to_owned(),
            name: name.to_owned(),
            status,
            ..ServiceItem::default()
        }
    }

    /// Risk: a service that is down is buried in the list, or the detail panel keeps showing a
    /// service that no longer exists.
    #[test]
    fn services_list_problems_first_and_drop_a_lost_selection() {
        let mut state = InfraState::default();
        state.set_services(vec![
            service("a", "Adguard", HealthStatus::Unknown),
            service("g", "Grafana", HealthStatus::Down),
            service("b", "Bitwarden", HealthStatus::Up),
        ]);
        let names: Vec<_> = state.services.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["Grafana", "Adguard", "Bitwarden"]);

        state.filter_services(ListFilter::Narrow);
        assert_eq!(state.services.shown_count(), 1);
        state.search_services("bit");
        assert_eq!(state.services.shown_count(), 0);

        state.selected_service_id = Some("g".to_owned());
        state.set_services(vec![service("a", "Adguard", HealthStatus::Up)]);
        assert!(state.selected_service().is_none() && state.selected_service_id.is_none());
    }
}
