//! Services, containers, groups and the relations between devices.

use crate::rows::{RowFilter, Rows};
use crate::status::{ContainerStatus, HealthStatus};
use crate::topology::{Topology, TreeRow};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceItem {
    pub id: String,
    pub name: String,
    pub category: String,
    pub host_id: String,
    pub host_name: String,
    pub status: HealthStatus,
    /// Address to open in a browser.
    pub url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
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
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GroupItem {
    pub id: String,
    pub name: String,
    pub description: String,
    pub member_ids: Vec<String>,
    /// End of the maintenance window that is open now.
    pub maintenance_until_unix: Option<i64>,
}

/// Which rows a list shows.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ListFilter {
    #[default]
    All,
    /// Only the rows that may need a person, or for containers the running ones.
    Narrow,
}

impl RowFilter<ServiceItem> for ListFilter {
    fn shows(&self, service: &ServiceItem) -> bool {
        *self == Self::All || service.status.is_problem()
    }
}

impl RowFilter<ContainerItem> for ListFilter {
    fn shows(&self, container: &ContainerItem) -> bool {
        *self == Self::All || container.status == ContainerStatus::Running
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InfraState {
    pub topology: Topology,
    /// The rows of the Topology page. `DesktopState` keeps them in step.
    pub(crate) tree: Vec<TreeRow>,
    pub selected_topology_node_id: Option<String>,
    pub services: Rows<ServiceItem, ListFilter>,
    pub selected_service_id: Option<String>,
    pub containers: Rows<ContainerItem, ListFilter>,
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

    /// The devices of the Topology page, each one below the device it runs on.
    pub fn topology_rows(&self) -> &[TreeRow] {
        &self.tree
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

    fn service(id: &str, name: &str, status: HealthStatus) -> ServiceItem {
        ServiceItem {
            id: id.to_owned(),
            name: name.to_owned(),
            category: String::new(),
            host_id: String::new(),
            host_name: String::new(),
            status,
            url: None,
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

        state.services.set_filter(ListFilter::Narrow);
        assert_eq!(state.services.shown_count(), 1);

        state.selected_service_id = Some("g".to_owned());
        state.set_services(vec![service("a", "Adguard", HealthStatus::Up)]);
        assert!(state.selected_service().is_none() && state.selected_service_id.is_none());
    }
}
