//! Pure infrastructure state models for Topology, Services, Containers, and Groups (zero GPUI).

use std::collections::{BTreeSet, VecDeque};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TopologyNodeItem {
    pub id: String,
    pub name: String,
    pub role: String,
    pub status: String,
    pub address: String,
    pub group_id: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TopologyEdgeItem {
    pub source_id: String,
    pub target_id: String,
    pub kind: String,
    pub latency_ms: Option<u32>,
    pub degraded: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ServiceItem {
    pub id: String,
    pub name: String,
    pub host_id: String,
    pub host_name: String,
    pub protocol: String,
    pub port: u16,
    pub status: String,
    pub latency_ms: Option<u32>,
    pub last_check_unix: i64,
    pub endpoint: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContainerAction {
    Start,
    Stop,
    Restart,
}

impl ContainerAction {
    pub const fn label(self) -> &'static str {
        match self {
            ContainerAction::Start => "Start",
            ContainerAction::Stop => "Stop",
            ContainerAction::Restart => "Restart",
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ContainerItem {
    pub id: String,
    pub name: String,
    pub host_id: String,
    pub host_name: String,
    pub image: String,
    pub status: String,
    pub ports: Vec<String>,
    pub uptime_secs: u64,
}

impl ContainerItem {
    pub fn is_running(&self) -> bool {
        matches!(
            self.status.trim().to_ascii_lowercase().as_str(),
            "running" | "healthy"
        )
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GroupItem {
    pub id: String,
    pub name: String,
    pub profile: String,
    pub member_ids: Vec<String>,
    pub maintenance: bool,
    pub maintenance_until_unix: Option<i64>,
    pub description: String,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct StatusCounts {
    pub total: usize,
    pub online: usize,
    pub degraded: usize,
    pub offline: usize,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ContainerCounts {
    pub total: usize,
    pub running: usize,
    pub degraded: usize,
    pub stopped: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InfraUiEvent {
    SelectTopologyNode(Option<String>),
    SelectService(Option<String>),
    SetContainersRunningOnly(bool),
    RequestContainerAction {
        container_id: String,
        action: ContainerAction,
    },
    SelectGroup(Option<String>),
    ToggleGroupMaintenance(String),
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InfraState {
    pub topology_nodes: Vec<TopologyNodeItem>,
    pub topology_edges: Vec<TopologyEdgeItem>,
    pub selected_topology_node_id: Option<String>,
    pub services: Vec<ServiceItem>,
    pub selected_service_id: Option<String>,
    pub containers: Vec<ContainerItem>,
    pub containers_running_only: bool,
    pub last_container_action: Option<(String, ContainerAction)>,
    pub groups: Vec<GroupItem>,
    pub selected_group_id: Option<String>,
}

impl InfraState {
    pub fn set_topology(
        &mut self,
        mut nodes: Vec<TopologyNodeItem>,
        mut edges: Vec<TopologyEdgeItem>,
    ) {
        nodes.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.id.cmp(&b.id)));
        edges.sort_by(|a, b| {
            a.source_id
                .cmp(&b.source_id)
                .then_with(|| a.target_id.cmp(&b.target_id))
                .then_with(|| a.kind.cmp(&b.kind))
        });
        retain_selection(&mut self.selected_topology_node_id, |id| {
            nodes.iter().any(|n| n.id == id)
        });
        self.topology_nodes = nodes;
        self.topology_edges = edges;
    }

    pub fn select_topology_node(&mut self, node_id: Option<String>) -> bool {
        set_selection(&mut self.selected_topology_node_id, node_id)
    }

    pub fn selected_topology_node(&self) -> Option<&TopologyNodeItem> {
        let selected = self.selected_topology_node_id.as_deref()?;
        self.topology_node(selected)
    }

    pub fn topology_node(&self, node_id: &str) -> Option<&TopologyNodeItem> {
        self.topology_nodes.iter().find(|node| node.id == node_id)
    }

    pub fn upstream_neighbors(
        &self,
        node_id: &str,
    ) -> Vec<(&TopologyEdgeItem, Option<&TopologyNodeItem>)> {
        self.topology_edges
            .iter()
            .filter(|edge| edge.target_id == node_id)
            .map(|edge| (edge, self.topology_node(&edge.source_id)))
            .collect()
    }

    pub fn downstream_neighbors(
        &self,
        node_id: &str,
    ) -> Vec<(&TopologyEdgeItem, Option<&TopologyNodeItem>)> {
        self.topology_edges
            .iter()
            .filter(|edge| edge.source_id == node_id)
            .map(|edge| (edge, self.topology_node(&edge.target_id)))
            .collect()
    }

    /// Returns sorted transitive downstream node IDs reachable from `node_id`, excluding itself.
    pub fn downstream_impact_ids(&self, node_id: &str) -> Vec<String> {
        let mut visited = BTreeSet::new();
        let mut queue = VecDeque::new();
        queue.push_back(None);
        while let Some(current) = queue.pop_front() {
            let source = current.unwrap_or(node_id);
            for edge in &self.topology_edges {
                if edge.source_id == source
                    && edge.target_id != node_id
                    && visited.insert(edge.target_id.as_str())
                {
                    queue.push_back(Some(edge.target_id.as_str()));
                }
            }
        }
        visited.into_iter().map(str::to_owned).collect()
    }

    pub fn downstream_impact_nodes(&self, node_id: &str) -> Vec<&TopologyNodeItem> {
        let affected: BTreeSet<String> = self.downstream_impact_ids(node_id).into_iter().collect();
        self.topology_nodes
            .iter()
            .filter(|node| affected.contains(&node.id))
            .collect()
    }

    pub fn topology_status_counts(&self) -> StatusCounts {
        tally_statuses(self.topology_nodes.iter().map(|node| node.status.as_str()))
    }

    pub fn set_services(&mut self, mut services: Vec<ServiceItem>) {
        services.sort_by(|a, b| {
            a.name
                .cmp(&b.name)
                .then_with(|| a.host_name.cmp(&b.host_name))
                .then_with(|| a.id.cmp(&b.id))
        });
        retain_selection(&mut self.selected_service_id, |id| {
            services.iter().any(|s| s.id == id)
        });
        self.services = services;
    }

    pub fn select_service(&mut self, service_id: Option<String>) -> bool {
        set_selection(&mut self.selected_service_id, service_id)
    }

    pub fn selected_service(&self) -> Option<&ServiceItem> {
        let selected = self.selected_service_id.as_deref()?;
        self.services.iter().find(|service| service.id == selected)
    }

    pub fn service_status_counts(&self) -> StatusCounts {
        tally_statuses(self.services.iter().map(|service| service.status.as_str()))
    }

    pub fn set_containers(&mut self, mut containers: Vec<ContainerItem>) {
        containers.sort_by(|a, b| {
            a.name
                .cmp(&b.name)
                .then_with(|| a.host_name.cmp(&b.host_name))
                .then_with(|| a.id.cmp(&b.id))
        });
        if let Some((last_id, _)) = &self.last_container_action
            && !containers.iter().any(|container| &container.id == last_id)
        {
            self.last_container_action = None;
        }
        self.containers = containers;
    }

    pub fn set_containers_running_only(&mut self, running_only: bool) -> bool {
        if self.containers_running_only == running_only {
            return false;
        }
        self.containers_running_only = running_only;
        true
    }

    pub fn filtered_containers(&self) -> Vec<&ContainerItem> {
        self.containers
            .iter()
            .filter(|c| !self.containers_running_only || c.is_running())
            .collect()
    }

    pub fn container_counts(&self) -> ContainerCounts {
        let mut counts = ContainerCounts {
            total: self.containers.len(),
            ..ContainerCounts::default()
        };
        for container in &self.containers {
            match container.status.trim().to_ascii_lowercase().as_str() {
                "running" | "healthy" => counts.running += 1,
                "restarting" | "paused" | "degraded" | "warning" | "warn" => counts.degraded += 1,
                _ => counts.stopped += 1,
            }
        }
        counts
    }

    pub fn record_container_action(&mut self, container_id: &str, action: ContainerAction) -> bool {
        let trimmed = container_id.trim();
        let Some(container) = self.containers.iter().find(|item| item.id == trimmed) else {
            return false;
        };
        self.last_container_action = Some((container.id.clone(), action));
        true
    }

    pub fn set_groups(&mut self, mut groups: Vec<GroupItem>) {
        groups.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.id.cmp(&b.id)));
        retain_selection(&mut self.selected_group_id, |id| {
            groups.iter().any(|g| g.id == id)
        });
        self.groups = groups;
    }

    pub fn select_group(&mut self, group_id: Option<String>) -> bool {
        set_selection(&mut self.selected_group_id, group_id)
    }

    pub fn selected_group(&self) -> Option<&GroupItem> {
        let selected = self.selected_group_id.as_deref()?;
        self.groups.iter().find(|group| group.id == selected)
    }

    pub fn maintenance_group_count(&self) -> usize {
        self.groups.iter().filter(|group| group.maintenance).count()
    }

    /// Counts unique non-empty member IDs across all groups currently in maintenance.
    pub fn maintenance_member_count(&self) -> usize {
        let mut unique = BTreeSet::new();
        for group in self.groups.iter().filter(|group| group.maintenance) {
            for member_id in &group.member_ids {
                let trimmed = member_id.trim();
                if !trimmed.is_empty() {
                    unique.insert(trimmed);
                }
            }
        }
        unique.len()
    }

    pub fn toggle_group_maintenance(&mut self, group_id: &str) -> bool {
        let trimmed = group_id.trim();
        let Some(group) = self.groups.iter_mut().find(|item| item.id == trimmed) else {
            return false;
        };
        group.maintenance = !group.maintenance;
        if !group.maintenance {
            group.maintenance_until_unix = None;
        }
        true
    }

    pub fn apply_event(&mut self, event: InfraUiEvent) -> bool {
        match event {
            InfraUiEvent::SelectTopologyNode(id) => self.select_topology_node(id),
            InfraUiEvent::SelectService(id) => self.select_service(id),
            InfraUiEvent::SetContainersRunningOnly(flag) => self.set_containers_running_only(flag),
            InfraUiEvent::RequestContainerAction {
                container_id,
                action,
            } => self.record_container_action(&container_id, action),
            InfraUiEvent::SelectGroup(id) => self.select_group(id),
            InfraUiEvent::ToggleGroupMaintenance(id) => self.toggle_group_maintenance(&id),
        }
    }
}

fn set_selection(slot: &mut Option<String>, value: Option<String>) -> bool {
    let next = value
        .map(|id| id.trim().to_owned())
        .filter(|id| !id.is_empty());
    if *slot == next {
        return false;
    }
    *slot = next;
    true
}

fn retain_selection(slot: &mut Option<String>, mut exists: impl FnMut(&str) -> bool) {
    if let Some(selected) = slot.as_deref()
        && !exists(selected)
    {
        *slot = None;
    }
}

fn tally_statuses<'a>(statuses: impl Iterator<Item = &'a str>) -> StatusCounts {
    let mut counts = StatusCounts::default();
    for status in statuses {
        counts.total += 1;
        match status.trim().to_ascii_lowercase().as_str() {
            "online" | "healthy" => counts.online += 1,
            "degraded" | "warning" | "warn" => counts.degraded += 1,
            _ => counts.offline += 1,
        }
    }
    counts
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(id: &str, name: &str, status: &str) -> TopologyNodeItem {
        TopologyNodeItem {
            id: id.into(),
            name: name.into(),
            status: status.into(),
            ..Default::default()
        }
    }

    fn edge(src: &str, dst: &str) -> TopologyEdgeItem {
        TopologyEdgeItem {
            source_id: src.into(),
            target_id: dst.into(),
            ..Default::default()
        }
    }

    fn svc(id: &str, name: &str, status: &str) -> ServiceItem {
        ServiceItem {
            id: id.into(),
            name: name.into(),
            status: status.into(),
            ..Default::default()
        }
    }

    fn ctr(id: &str, name: &str, status: &str) -> ContainerItem {
        ContainerItem {
            id: id.into(),
            name: name.into(),
            status: status.into(),
            ..Default::default()
        }
    }

    fn grp(id: &str, name: &str, members: &[&str], maint: bool) -> GroupItem {
        GroupItem {
            id: id.into(),
            name: name.into(),
            member_ids: members.iter().copied().map(str::to_owned).collect(),
            maintenance: maint,
            maintenance_until_unix: maint.then_some(1_797_785_335),
            ..Default::default()
        }
    }

    /// Risk: cyclic topology edges can loop forever during impact analysis, and stale
    /// node selections after refresh leave the detail panel targeting removed hosts.
    #[test]
    fn topology_handles_cycles_impact_and_stale_selection() {
        let mut s = InfraState::default();
        s.select_topology_node(Some("removed".into()));
        s.set_topology(
            vec![
                node("app", "app01", "degraded"),
                node("gw", "gw01", "online"),
                node("db", "db01", "offline"),
            ],
            vec![
                edge("gw", "app"),
                edge("gw", "gw"),
                edge("app", "db"),
                edge("db", "gw"),
                edge("db", "ext"),
            ],
        );
        assert!(s.selected_topology_node().is_none());
        let tc = s.topology_status_counts();
        assert_eq!((tc.total, tc.online, tc.degraded, tc.offline), (3, 1, 1, 1));
        assert!(s.apply_event(InfraUiEvent::SelectTopologyNode(Some("gw".into()))));
        assert!(!s.apply_event(InfraUiEvent::SelectTopologyNode(Some("gw".into()))));
        assert_eq!(s.upstream_neighbors("gw").len(), 2);
        assert_eq!(s.downstream_neighbors("gw").len(), 2);
        assert_eq!(s.downstream_impact_ids("gw"), vec!["app", "db", "ext"]);
        let names = s.downstream_impact_nodes("gw");
        assert_eq!(
            (names[0].name.as_str(), names[1].name.as_str()),
            ("app01", "db01")
        );
    }

    /// Risk: stale service/container selections, leaking stopped containers under the
    /// running-only filter, or misreporting actions for unknown/removed containers.
    #[test]
    fn services_and_containers_filter_select_and_clear_removed_actions() {
        let mut s = InfraState::default();
        s.set_services(vec![
            svc("s2", "proxy", "degraded"),
            svc("s1", "dns", "healthy"),
            svc("s3", "bak", "offline"),
        ]);
        assert!(s.apply_event(InfraUiEvent::SelectService(Some("s2".into()))));
        let sc = s.service_status_counts();
        assert_eq!((sc.total, sc.online, sc.degraded, sc.offline), (3, 1, 1, 1));
        s.set_services(vec![svc("s1", "dns", "online")]);
        assert!(s.selected_service().is_none());

        s.set_containers(vec![
            ctr("c1", "proxy", "running"),
            ctr("c2", "job", "stopped"),
            ctr("c3", "kv", "restarting"),
        ]);
        let cc = s.container_counts();
        assert_eq!(
            (cc.total, cc.running, cc.degraded, cc.stopped),
            (3, 1, 1, 1)
        );
        assert!(!s.apply_event(InfraUiEvent::SetContainersRunningOnly(false)));
        assert!(s.apply_event(InfraUiEvent::SetContainersRunningOnly(true)));
        assert_eq!(s.filtered_containers().len(), 1);
        assert!(!s.record_container_action("missing", ContainerAction::Start));
        let action = ContainerAction::Start;
        assert!(s.apply_event(InfraUiEvent::RequestContainerAction {
            container_id: "c2".into(),
            action,
        }));
        assert_eq!(s.last_container_action, Some(("c2".into(), action)));
        s.set_containers(vec![ctr("c1", "proxy", "running")]);
        assert!(s.last_container_action.is_none());
    }

    /// Risk: overlapping maintenance groups double-count hosts or retain stale expiry
    /// timestamps after maintenance ends.
    #[test]
    fn groups_deduplicate_maintenance_members_and_toggle() {
        let mut s = InfraState::default();
        s.set_groups(vec![
            grp("g2", "storage", &["nas01", "pve02"], true),
            grp("g1", "core", &["pve01", "nas01", "  "], true),
            grp("g3", "edge", &["gw01"], false),
        ]);
        assert_eq!(s.maintenance_group_count(), 2);
        assert_eq!(s.maintenance_member_count(), 3);
        assert!(s.apply_event(InfraUiEvent::ToggleGroupMaintenance("g1".into())));
        assert_eq!(s.maintenance_group_count(), 1);
        assert_eq!(s.maintenance_member_count(), 2);
        assert_eq!(s.groups[0].id, "g1");
        assert!(s.groups[0].maintenance_until_unix.is_none());
        assert!(!s.apply_event(InfraUiEvent::ToggleGroupMaintenance("missing".into())));
        assert!(s.apply_event(InfraUiEvent::SelectGroup(Some("g2".into()))));
        s.set_groups(vec![grp("g1", "core", &["pve01"], false)]);
        assert!(s.selected_group().is_none());
    }
}
