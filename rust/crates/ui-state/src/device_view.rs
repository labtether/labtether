//! The view of one device on the Devices page: which part is open, what the Hub is asked for,
//! and what came back. Only the open part is kept, so nothing old is shown as new.

use labtether_client_core::connections::ConnectionKind;
use labtether_client_core::device_details::{
    CronRecord, DeviceList, InterfaceRecord, LogLineRecord, MetricHistoryRecord, MountRecord,
    PackageChangeRecord, PackageRecord, ProcessRecord, ServiceRecord,
};

use crate::connection::HubFailure;
use crate::logs::contains_ignoring_case;
use crate::rows::{RowFilter, Rows};
use crate::{DesktopState, NodeRecord};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum DevicePart {
    #[default]
    Overview,
    Processes,
    Services,
    Packages,
    Disks,
    Network,
    Cron,
}

impl DevicePart {
    pub const ALL: [Self; 7] = [
        Self::Overview,
        Self::Processes,
        Self::Services,
        Self::Packages,
        Self::Disks,
        Self::Network,
        Self::Cron,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Overview => "Overview",
            Self::Processes => "Processes",
            Self::Services => "Services",
            Self::Packages => "Packages",
            Self::Disks => "Disks",
            Self::Network => "Network",
            Self::Cron => "Cron",
        }
    }

    /// The word the agent sends when it can do this, the area of the Hub, and the name in
    /// element ids.
    pub const fn area(self) -> &'static str {
        match self {
            Self::Overview => "assets",
            Self::Processes => "processes",
            Self::Services => "services",
            Self::Packages => "packages",
            Self::Disks => "disks",
            Self::Network => "network",
            Self::Cron => "cron",
        }
    }

    /// Lists long enough to search.
    pub const fn has_filter(self) -> bool {
        matches!(
            self,
            Self::Processes | Self::Services | Self::Packages | Self::Cron
        )
    }
}

/// How far back the charts go.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum HistoryWindow {
    #[default]
    Hour,
    SixHours,
    Day,
}

impl HistoryWindow {
    pub const ALL: [Self; 3] = [Self::Hour, Self::SixHours, Self::Day];

    /// The word in the address of the Hub.
    pub const fn word(self) -> &'static str {
        match self {
            Self::Hour => "1h",
            Self::SixHours => "6h",
            Self::Day => "24h",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Hour => "1 h",
            Self::SixHours => "6 h",
            Self::Day => "24 h",
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ProcessSort {
    #[default]
    Cpu,
    Memory,
}

impl ProcessSort {
    pub const fn word(self) -> &'static str {
        match self {
            Self::Cpu => "cpu",
            Self::Memory => "memory",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Cpu => "CPU",
            Self::Memory => "Memory",
        }
    }
}

/// What the Hub is asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PartQuery {
    History(HistoryWindow),
    Processes(ProcessSort),
    Services,
    ServiceLog(String),
    Updates,
    Installed,
    Disks,
    Network,
    Cron,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceQuery {
    pub asset_id: String,
    pub part: PartQuery,
    /// Goes up when a person or an action asks for the same again.
    pub round: u64,
}

/// What the Hub answered.
#[derive(Debug, Clone, PartialEq)]
pub enum PartData {
    History(MetricHistoryRecord),
    Processes(DeviceList<ProcessRecord>),
    Services(DeviceList<ServiceRecord>),
    ServiceLog(DeviceList<LogLineRecord>),
    /// Updates or installed packages, and how the latest change went.
    Packages(DeviceList<PackageRecord>, Option<PackageChangeRecord>),
    Disks(DeviceList<MountRecord>),
    Network(DeviceList<InterfaceRecord>),
    Cron(DeviceList<CronRecord>),
}

/// Text that a row must hold.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TextFilter(pub String);

impl TextFilter {
    fn finds(&self, texts: &[&str]) -> bool {
        let query = self.0.trim();
        query.is_empty() || texts.iter().any(|text| contains_ignoring_case(text, query))
    }
}

impl RowFilter<ProcessRecord> for TextFilter {
    fn shows(&self, process: &ProcessRecord) -> bool {
        self.finds(&[&process.name, &process.command, &process.user])
    }
}

impl RowFilter<ServiceRecord> for TextFilter {
    fn shows(&self, service: &ServiceRecord) -> bool {
        self.finds(&[&service.name, &service.description])
    }
}

impl RowFilter<PackageRecord> for TextFilter {
    fn shows(&self, package: &PackageRecord) -> bool {
        self.finds(&[&package.name])
    }
}

impl RowFilter<CronRecord> for TextFilter {
    fn shows(&self, job: &CronRecord) -> bool {
        self.finds(&[&job.command, &job.user, &job.schedule])
    }
}

impl RowFilter<LogLineRecord> for TextFilter {
    fn shows(&self, _: &LogLineRecord) -> bool {
        true
    }
}

/// The rows on screen.
#[derive(Debug, Clone, Default, PartialEq)]
pub enum PartContent {
    /// The first answer is on its way.
    #[default]
    Loading,
    Failed(HubFailure),
    History(MetricHistoryRecord),
    Processes(Rows<ProcessRecord, TextFilter>),
    Services(Rows<ServiceRecord, TextFilter>),
    ServiceLog(Rows<LogLineRecord, TextFilter>),
    Packages(Rows<PackageRecord, TextFilter>),
    Disks(Vec<MountRecord>),
    Network(Vec<InterfaceRecord>),
    Cron(Rows<CronRecord, TextFilter>),
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct DeviceView {
    pub asset_id: String,
    pub part: DevicePart,
    pub window: HistoryWindow,
    pub sort: ProcessSort,
    /// Shows the installed packages, not the updates.
    pub installed: bool,
    /// The service whose log is open.
    pub log_of: Option<String>,
    pub query: String,
    pub content: PartContent,
    /// How many rows the device has when it did not send them all.
    pub total: Option<usize>,
    /// The latest installation or update of packages.
    pub package_change: Option<PackageChangeRecord>,
    /// Why the newest answer is missing while older rows are still on screen.
    pub stale: Option<HubFailure>,
    round: u64,
}

impl DeviceView {
    pub fn new(asset_id: impl Into<String>) -> Self {
        Self {
            asset_id: asset_id.into(),
            ..Self::default()
        }
    }

    /// Changes what is shown. The old rows go, because they answer another question.
    pub fn show(&mut self, change: impl FnOnce(&mut Self)) {
        let old = self.part_query();
        change(self);
        if self.part_query() != old {
            self.content = PartContent::Loading;
            self.total = None;
            self.stale = None;
        }
    }

    pub fn open_part(&mut self, part: DevicePart) {
        if self.part != part {
            self.query.clear();
        }
        self.show(|view| {
            view.part = part;
            view.log_of = None;
        });
    }

    /// Asks again. The rows stay until the answer is here.
    pub fn reload(&mut self) {
        self.round += 1;
        if matches!(self.content, PartContent::Failed(_)) {
            self.content = PartContent::Loading;
        }
    }

    fn part_query(&self) -> PartQuery {
        match (self.part, &self.log_of) {
            (DevicePart::Overview, _) => PartQuery::History(self.window),
            (DevicePart::Processes, _) => PartQuery::Processes(self.sort),
            (DevicePart::Services, Some(service)) => PartQuery::ServiceLog(service.clone()),
            (DevicePart::Services, None) => PartQuery::Services,
            (DevicePart::Packages, _) if self.installed => PartQuery::Installed,
            (DevicePart::Packages, _) => PartQuery::Updates,
            (DevicePart::Disks, _) => PartQuery::Disks,
            (DevicePart::Network, _) => PartQuery::Network,
            (DevicePart::Cron, _) => PartQuery::Cron,
        }
    }

    pub fn device_query(&self) -> DeviceQuery {
        DeviceQuery {
            asset_id: self.asset_id.clone(),
            part: self.part_query(),
            round: self.round,
        }
    }

    pub fn search(&mut self, query: String) {
        self.query = query;
        let filter = TextFilter(self.query.clone());
        match &mut self.content {
            PartContent::Processes(rows) => rows.set_filter(filter),
            PartContent::Services(rows) => rows.set_filter(filter),
            PartContent::Packages(rows) => rows.set_filter(filter),
            PartContent::Cron(rows) => rows.set_filter(filter),
            _ => {}
        }
    }

    /// Takes an answer, unless a person looks at something else by now. Returns whether the
    /// page looks different.
    pub fn take(&mut self, query: &DeviceQuery, answer: Result<PartData, HubFailure>) -> bool {
        if query.asset_id != self.asset_id || query.part != self.part_query() {
            return false;
        }
        let data = match answer {
            Ok(data) => data,
            Err(failure) => {
                let has_rows =
                    !matches!(self.content, PartContent::Loading | PartContent::Failed(_));
                let change = if has_rows {
                    self.stale.replace(failure.clone()) != Some(failure)
                } else {
                    let failed = PartContent::Failed(failure);
                    std::mem::replace(&mut self.content, failed.clone()) != failed
                };
                return change;
            }
        };
        let was_stale = self.stale.take().is_some();
        let old_change = self.package_change.clone();
        let (content, total) = self.content_of(data);
        let same = same_rows(&self.content, &content) && self.total == total;
        if !same {
            self.content = content;
            self.total = total;
        }
        !same || was_stale || self.package_change != old_change
    }

    fn content_of(&mut self, data: PartData) -> (PartContent, Option<usize>) {
        let filter = TextFilter(self.query.clone());
        match data {
            PartData::History(history) => (PartContent::History(history), None),
            PartData::Processes(list) => {
                (PartContent::Processes(rows(list.rows, filter)), list.total)
            }
            PartData::Services(mut list) => {
                list.rows.sort_by(|a, b| {
                    let key = |service: &ServiceRecord| {
                        (service_state(service), service.name.to_lowercase())
                    };
                    key(a).cmp(&key(b))
                });
                (PartContent::Services(rows(list.rows, filter)), list.total)
            }
            PartData::ServiceLog(mut list) => {
                // Newest first, as on the Logs page. A device reads its journal from the start.
                if list.rows.first().map(|line| &line.timestamp)
                    < list.rows.last().map(|line| &line.timestamp)
                {
                    list.rows.reverse();
                }
                let rows = rows(list.rows, TextFilter::default());
                (PartContent::ServiceLog(rows), None)
            }
            PartData::Packages(mut list, change) => {
                self.package_change = change;
                list.rows.sort_by(|a, b| a.name.cmp(&b.name));
                (PartContent::Packages(rows(list.rows, filter)), list.total)
            }
            PartData::Disks(list) => (PartContent::Disks(list.rows), list.total),
            PartData::Network(list) => (PartContent::Network(list.rows), list.total),
            PartData::Cron(list) => (PartContent::Cron(rows(list.rows, filter)), list.total),
        }
    }
}

fn rows<T, F: RowFilter<T> + Default>(items: Vec<T>, filter: F) -> Rows<T, F> {
    let mut rows = Rows::default();
    rows.set_filter(filter);
    rows.set_items(items);
    rows
}

/// Compares what is shown, not how often a list was set.
fn same_rows(old: &PartContent, new: &PartContent) -> bool {
    match (old, new) {
        (PartContent::Processes(old), PartContent::Processes(new)) => **old == **new,
        (PartContent::Services(old), PartContent::Services(new)) => **old == **new,
        (PartContent::ServiceLog(old), PartContent::ServiceLog(new)) => **old == **new,
        (PartContent::Packages(old), PartContent::Packages(new)) => **old == **new,
        (PartContent::Cron(old), PartContent::Cron(new)) => **old == **new,
        (old, new) => old == new,
    }
}

/// State of a service on a device. The order puts problems first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ServiceState {
    Failed,
    /// Starting or stopping right now.
    Changing,
    Running,
    /// Did its work and ended, as it should.
    Finished,
    Stopped,
}

impl ServiceState {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Failed => "Failed",
            Self::Changing => "Changing",
            Self::Running => "Running",
            Self::Finished => "Finished",
            Self::Stopped => "Stopped",
        }
    }
}

pub fn service_state(service: &ServiceRecord) -> ServiceState {
    match (service.active_state.as_str(), service.sub_state.as_str()) {
        ("failed", _) => ServiceState::Failed,
        ("activating" | "deactivating" | "reloading", _) => ServiceState::Changing,
        ("active", "exited") => ServiceState::Finished,
        ("active", _) => ServiceState::Running,
        _ => ServiceState::Stopped,
    }
}

/// Memory and disks, in the units of `free` and `df`.
pub fn format_byte_size(bytes: u64) -> String {
    match bytes {
        b if b >= 1 << 40 => format!("{:.1} TiB", b as f64 / (1_u64 << 40) as f64),
        b if b >= 1 << 30 => format!("{:.1} GiB", b as f64 / (1_u64 << 30) as f64),
        b if b >= 1 << 20 => format!("{:.1} MiB", b as f64 / (1_u64 << 20) as f64),
        b if b >= 1 << 10 => format!("{:.1} KiB", b as f64 / (1_u64 << 10) as f64),
        b => format!("{b} B"),
    }
}

impl DesktopState {
    /// The open view, while its device is still in the list.
    pub fn open_view(&self) -> Option<(&DeviceView, &NodeRecord)> {
        let view = self.device_view.as_ref()?;
        Some((view, self.node(&view.asset_id)?))
    }

    /// Whether the agent of a device said that it can do `word`.
    pub fn device_can(node: &NodeRecord, word: &str) -> bool {
        node.capabilities.iter().any(|name| name == word)
    }

    /// The parts this device has and this person may see.
    pub fn device_parts(&self, node: &NodeRecord) -> Vec<DevicePart> {
        let shown = |part: &DevicePart| {
            // An agent measures a device. A server that the Hub asks says only that it is there.
            let offered = match part {
                DevicePart::Overview => ConnectionKind::parse(&node.platform).is_none(),
                part => Self::device_can(node, part.area()),
            };
            offered && self.can(&format!("{}:read", part.area()))
        };
        DevicePart::ALL.into_iter().filter(shown).collect()
    }

    /// What to ask the Hub for while the view is on screen. The history is with the Hub, the
    /// rest only with a device that is connected.
    pub fn device_query(&self) -> Option<DeviceQuery> {
        let (view, node) = self.open_view()?;
        (node.connected || view.part == DevicePart::Overview).then(|| view.device_query())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn processes(names: &[&str]) -> PartData {
        let rows = names.iter().enumerate().map(|(index, name)| ProcessRecord {
            pid: 100 + index as i64,
            name: (*name).to_owned(),
            ..ProcessRecord::default()
        });
        PartData::Processes(DeviceList {
            rows: rows.collect(),
            total: None,
        })
    }

    /// Risk: an answer that comes late shows the processes of another device or another order,
    /// and a person stops the wrong one.
    #[test]
    fn only_the_answer_to_the_open_part_is_shown() {
        let mut view = DeviceView::new("nas01");
        view.open_part(DevicePart::Processes);
        let by_cpu = view.device_query();
        assert!(view.take(&by_cpu, Ok(processes(&["nginx", "sshd"]))));
        // The same rows again are no reason to draw.
        assert!(!view.take(&by_cpu, Ok(processes(&["nginx", "sshd"]))));
        view.search("ssh".to_owned());
        let PartContent::Processes(rows) = &view.content else {
            panic!("no processes");
        };
        assert_eq!(rows.shown_at(0).unwrap().name, "sshd");

        view.show(|view| view.sort = ProcessSort::Memory);
        assert_eq!(view.content, PartContent::Loading);
        assert!(!view.take(&by_cpu, Ok(processes(&["nginx"]))));
        let mut other = DeviceView::new("nas02");
        other.open_part(DevicePart::Processes);
        assert!(!other.take(&by_cpu, Ok(processes(&["nginx"]))));
        assert_eq!(other.content, PartContent::Loading);
    }

    /// Risk: a device that stopped answering keeps its old rows without a word about it.
    #[test]
    fn old_rows_say_that_the_newest_answer_is_missing() {
        let mut view = DeviceView::new("nas01");
        view.open_part(DevicePart::Processes);
        let query = view.device_query();
        view.take(&query, Ok(processes(&["nginx"])));
        let gone = HubFailure::Said("nas01 is not connected.".to_owned());
        assert!(view.take(&query, Err(gone.clone())));
        assert_eq!(view.stale, Some(gone));
        assert!(matches!(view.content, PartContent::Processes(_)));
        assert!(view.take(&query, Ok(processes(&["nginx"]))));
        assert_eq!(view.stale, None);
    }
}
