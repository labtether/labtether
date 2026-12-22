//! Pure client state machines for the LabTether desktop app (zero GPUI dependency).

mod access;
mod admin_ui;
mod alert_rules;
mod automation_ui;
mod connection;
mod device_action;
mod device_view;
pub mod files;
pub mod forms;
mod hub_action;
mod infra;
mod logs;
mod notifications;
mod palette;
mod rights;
mod rows;
mod settings;
mod status;
mod topology;

use std::collections::HashMap;

use files::FileDialog;
use forms::OpenForm;

pub use access::AccessState;
pub use admin_ui::{
    AdminUiState, ApiKeyItem, AuditFilter, AuditLogItem, AuditOutcome, EnrollmentTokenItem,
    SecurityPosture, UserItem,
};
pub use alert_rules::{AlertRuleItem, Compare, Measurement, Severity, duration};
pub use automation_ui::{
    ActionItem, AutomationUiState, DeliveryItem, HealthCheckItem, RunReport, RunStatus, RunStep,
    ScheduleItem, WebhookItem,
};
pub use connection::{
    ConnectError, ConnectField, ConnectForm, ConnectionState, HubFailure, complete_hub_address,
    hub_address, hub_name, pem_from_text,
};
pub use device_action::{DeviceAction, ServiceVerb};
pub use device_view::{
    DevicePart, DeviceQuery, DeviceView, HistoryWindow, PartContent, PartData, PartQuery,
    ProcessSort, ServiceState, TextFilter, format_byte_size, service_state,
};
pub use hub_action::{
    Confirmation, ContainerAction, GroupWindowKind, HubAction, PowerAction, Target,
};
pub use infra::{
    ContainerHostItem, ContainerItem, GroupItem, GroupWindow, InfraState, ListFilter, ServiceItem,
    SilenceItem,
};
pub use labtether_client_core::connections::{
    ConnectionKind, ConnectionRecord, ConnectionTest, GuestAction, StorageVolume,
};
pub use labtether_client_core::device_details;
pub use labtether_client_core::hub_records::{AlertRecord, NodeMetrics, NodeRecord, RuleBreach};
pub use labtether_client_core::record_edits::{Percent, StepRecord};
pub use labtether_client_core::{AlertSummary, NodeSummary, cron};
pub use logs::{DEFAULT_LOG_MAX_ROWS, LogFilter, LogLevelFilter, LogRow, LogStreamState};
pub use notifications::{MAX_VISIBLE_TOASTS, NotificationState, ToastItem, ToastLevel};
pub use palette::{CommandPaletteState, PaletteEntry, PaletteTarget, PaletteUiEvent};
pub use rights::{Rights, SignInKind};
pub use rows::{RowFilter, Rows};
pub use settings::{SettingsDraft, validate_hub_url};
pub use status::{ContainerStatus, DeviceStatus, HealthStatus, platform_label, title_case};
pub use topology::{Link, Relation, Topology, TopologyEdge, TreeRow};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Dashboard,
    Devices,
    Topology,
    Services,
    Containers,
    Terminal,
    Files,
    RemoteView,
    Logs,
    Alerts,
    Actions,
    Webhooks,
    Schedules,
    Groups,
    Health,
    Users,
    Security,
    AuditLog,
    Settings,
}

/// A block of pages in the sidebar.
pub struct PageGroup {
    /// `None` for the first block, which needs no heading.
    pub title: Option<&'static str>,
    pub pages: &'static [Page],
}

impl Page {
    /// The sidebar, top to bottom.
    pub const GROUPS: [PageGroup; 6] = [
        PageGroup {
            title: None,
            pages: &[Page::Dashboard, Page::Alerts],
        },
        PageGroup {
            title: Some("Infrastructure"),
            pages: &[
                Page::Devices,
                Page::Services,
                Page::Containers,
                Page::Topology,
                Page::Groups,
            ],
        },
        PageGroup {
            title: Some("Access"),
            pages: &[Page::Terminal, Page::Files, Page::RemoteView],
        },
        PageGroup {
            title: Some("Monitoring"),
            pages: &[Page::Logs, Page::Health],
        },
        PageGroup {
            title: Some("Automation"),
            pages: &[Page::Actions, Page::Schedules, Page::Webhooks],
        },
        PageGroup {
            title: Some("Admin"),
            pages: &[Page::Users, Page::Security, Page::AuditLog, Page::Settings],
        },
    ];

    pub const ALL: [Page; 19] = [
        Page::Dashboard,
        Page::Devices,
        Page::Topology,
        Page::Services,
        Page::Containers,
        Page::Terminal,
        Page::Files,
        Page::RemoteView,
        Page::Logs,
        Page::Alerts,
        Page::Actions,
        Page::Webhooks,
        Page::Schedules,
        Page::Groups,
        Page::Health,
        Page::Users,
        Page::Security,
        Page::AuditLog,
        Page::Settings,
    ];

    pub const fn title(self) -> &'static str {
        match self {
            Page::Dashboard => "Dashboard",
            Page::Devices => "Devices",
            Page::Topology => "Topology",
            Page::Services => "Services",
            Page::Containers => "Containers",
            Page::Terminal => "Terminal",
            Page::Files => "Files",
            Page::RemoteView => "Remote View",
            Page::Logs => "Logs",
            Page::Alerts => "Alerts",
            Page::Actions => "Actions",
            Page::Webhooks => "Webhooks",
            Page::Schedules => "Schedules",
            Page::Groups => "Groups",
            Page::Health => "Health",
            Page::Users => "Users",
            Page::Security => "Security",
            Page::AuditLog => "Audit Log",
            Page::Settings => "Settings",
        }
    }

    /// Name used in element ids, such as `nav-audit-log`.
    pub const fn slug(self) -> &'static str {
        match self {
            Page::Dashboard => "dashboard",
            Page::Devices => "devices",
            Page::Topology => "topology",
            Page::Services => "services",
            Page::Containers => "containers",
            Page::Terminal => "terminal",
            Page::Files => "files",
            Page::RemoteView => "remote-view",
            Page::Logs => "logs",
            Page::Alerts => "alerts",
            Page::Actions => "actions",
            Page::Webhooks => "webhooks",
            Page::Schedules => "schedules",
            Page::Groups => "groups",
            Page::Health => "health",
            Page::Users => "users",
            Page::Security => "security",
            Page::AuditLog => "audit-log",
            Page::Settings => "settings",
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FleetCounts {
    pub total: usize,
    pub online: usize,
    pub degraded: usize,
    pub offline: usize,
    /// Devices that have not checked in yet.
    pub unknown: usize,
    /// Guests that are turned off.
    pub stopped: usize,
    /// Alerts that nobody has acknowledged.
    pub active_alerts: usize,
}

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

/// Which alerts the Alerts page shows.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum AlertFilter {
    /// Alerts that nobody has acknowledged.
    #[default]
    Open,
    WithAcknowledged,
}

impl RowFilter<AlertRecord> for AlertFilter {
    fn shows(&self, alert: &AlertRecord) -> bool {
        alert.active && (*self == Self::WithAcknowledged || !alert.acknowledged)
    }
}

/// The dialog that is open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Dialog {
    /// Asks before `HubAction` is sent.
    Confirm(HubAction),
    /// Sets up or changes the Hub, using [`DesktopState::connect_form`].
    Connection,
    Form(Box<OpenForm>),
    /// Something about one file or folder.
    File(Box<FileDialog>),
}

#[derive(Debug, Clone, PartialEq)]
pub struct DesktopState {
    pub active_page: Page,
    pub connection: ConnectionState,
    /// When the Hub last answered.
    pub last_sync_unix: Option<i64>,
    /// Pages whose list the Hub did not return in the last sync.
    pub failed_pages: Vec<Page>,
    /// Pages that this person or key may not see.
    pub closed_pages: Vec<Page>,
    /// Whether the lists other than devices and alerts have arrived.
    pub lists_loaded: bool,
    /// The app is still looking up which Hub to use.
    pub starting: bool,
    /// Problems first, then by name.
    pub nodes: Rows<NodeRecord, DeviceFilter>,
    /// Open ones first, then the newest.
    pub alerts: Rows<AlertRecord, AlertFilter>,
    device_places: HashMap<String, usize>,
    alert_places: HashMap<String, usize>,
    counts: FleetCounts,
    pub selected_asset_id: Option<String>,
    /// The view of one device, open on the Devices page.
    pub device_view: Option<DeviceView>,
    pub settings: SettingsDraft,
    pub connect_form: ConnectForm,
    /// Who the app is signed in as, in words such as "alice (Admin)".
    pub signed_in_as: Option<String>,
    /// `None` until the Hub has said it.
    pub rights: Option<Rights>,
    pub infra: InfraState,
    pub access: AccessState,
    pub automation: AutomationUiState,
    pub admin: AdminUiState,
    pub palette: CommandPaletteState,
    pub dialog: Option<Dialog>,
    /// Actions the Hub has not answered yet.
    pub pending: Vec<HubAction>,
    pub notifications: NotificationState,
    /// Why the app could not start the connection it was set up with.
    pub setup_error: Option<String>,
}

impl Default for DesktopState {
    fn default() -> Self {
        Self {
            active_page: Page::Dashboard,
            connection: ConnectionState::default(),
            last_sync_unix: None,
            failed_pages: Vec::new(),
            closed_pages: Vec::new(),
            lists_loaded: false,
            starting: false,
            nodes: Rows::default(),
            alerts: Rows::default(),
            device_places: HashMap::new(),
            alert_places: HashMap::new(),
            counts: FleetCounts::default(),
            selected_asset_id: None,
            device_view: None,
            settings: SettingsDraft::default(),
            connect_form: ConnectForm::default(),
            signed_in_as: None,
            rights: None,
            infra: InfraState::default(),
            access: AccessState::default(),
            automation: AutomationUiState::default(),
            admin: AdminUiState::default(),
            palette: CommandPaletteState::default(),
            dialog: None,
            pending: Vec::new(),
            notifications: NotificationState::default(),
            setup_error: None,
        }
    }
}

impl DesktopState {
    pub fn select_page(&mut self, page: Page) {
        self.active_page = page;
    }

    pub fn begin_connect(&mut self) {
        self.connection = ConnectionState::Connecting;
    }

    pub fn mark_connected(&mut self, now_unix: i64) {
        self.connection = ConnectionState::Connected;
        self.last_sync_unix = Some(now_unix);
        self.setup_error = None;
    }

    pub fn mark_offline(&mut self, failure: HubFailure) {
        self.connection = ConnectionState::Offline(failure);
    }

    /// Whether the lists hold what a Hub sent, even if that was a while ago.
    pub const fn has_synced(&self) -> bool {
        self.last_sync_unix.is_some()
    }

    /// Whether the app knows which Hub to use.
    pub fn has_hub(&self) -> bool {
        !self.settings.hub_url.is_empty()
    }

    /// Whether the list of `page` has arrived. Devices and alerts come before the others.
    pub const fn has_loaded(&self, page: Page) -> bool {
        match page {
            Page::Dashboard | Page::Devices | Page::Alerts => self.has_synced(),
            _ => self.has_synced() && self.lists_loaded,
        }
    }

    /// Forgets everything the last Hub sent. The open page stays.
    pub fn clear_hub_data(&mut self) {
        let fresh = Self::default();
        self.connection = fresh.connection;
        self.last_sync_unix = None;
        self.failed_pages.clear();
        self.closed_pages.clear();
        self.lists_loaded = false;
        self.set_nodes(Vec::<NodeRecord>::new());
        self.set_alerts(Vec::<AlertRecord>::new());
        self.selected_asset_id = None;
        self.device_view = None;
        self.signed_in_as = None;
        self.rights = None;
        self.infra = fresh.infra;
        self.access = fresh.access;
        self.automation = fresh.automation;
        self.admin = fresh.admin;
        self.pending.clear();
        self.setup_error = None;
    }

    pub fn is_pending(&self, action: &HubAction) -> bool {
        self.pending.contains(action)
    }

    /// Whether to show the control for `action`. The Hub has the last word.
    pub fn allows(&self, action: &HubAction) -> bool {
        let is_me = |id: &str| self.rights.as_ref().is_some_and(|me| me.user_id == id);
        if let HubAction::SetUserEnabled(user, false) = action
            && (is_me(&user.id) || self.admin.is_last_admin(&user.id))
        {
            return false;
        }
        self.rights.as_ref().is_none_or(|me| me.allows(action))
    }

    /// Whether the Hub accepts a change that needs `scope`.
    pub fn can(&self, scope: &str) -> bool {
        self.rights.as_ref().is_none_or(|me| me.can(scope))
    }

    /// [`Rights::can_look_inside`].
    pub fn can_look_inside(&self, scope: &str) -> bool {
        self.rights
            .as_ref()
            .is_none_or(|me| me.can_look_inside(scope))
    }

    /// Whether to offer the form for a new or saved record of this kind.
    pub fn may_save(&self, kind: labtether_client_core::record_edits::RecordKind) -> bool {
        self.rights.as_ref().is_none_or(|me| me.may_save(kind))
    }

    pub fn is_full_admin(&self) -> bool {
        self.rights.as_ref().is_none_or(Rights::is_full_admin)
    }

    /// The form in the open dialog.
    pub fn form_mut(&mut self) -> Option<&mut OpenForm> {
        match &mut self.dialog {
            Some(Dialog::Form(form)) => Some(form),
            _ => None,
        }
    }

    pub const fn fleet_counts(&self) -> FleetCounts {
        self.counts
    }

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
        self.infra.tree = self.infra.topology.tree(&self.nodes);
    }

    pub fn set_topology(&mut self, topology: Topology) {
        self.infra.tree = topology.tree(&self.nodes);
        self.infra.topology = topology;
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

    pub fn set_alerts(&mut self, alerts: Vec<impl Into<AlertRecord>>) {
        let mut alerts: Vec<AlertRecord> = alerts.into_iter().map(Into::into).collect();
        sort_alerts(&mut alerts);
        self.alert_places = places(alerts.iter().map(|alert| &alert.asset_id));
        self.counts.active_alerts = alerts.iter().filter(|alert| is_open(alert)).count();
        self.alerts.set_items(alerts);
    }

    /// The alert of a device that nobody has acknowledged.
    pub fn open_alert_of(&self, asset_id: &str) -> Option<&AlertRecord> {
        self.alerts
            .get(*self.alert_places.get(asset_id)?)
            .filter(|alert| is_open(alert))
    }

    /// Alerts that nobody has acknowledged.
    pub fn open_alerts(&self) -> impl Iterator<Item = &AlertRecord> {
        self.alerts.iter().take_while(|alert| is_open(alert))
    }

    pub fn configure_settings(&mut self, hub_url: impl Into<String>, has_token: bool) -> bool {
        self.settings.has_token = has_token;
        self.settings.set_hub_url(hub_url)
    }
}

fn is_open(alert: &AlertSummary) -> bool {
    alert.active && !alert.acknowledged
}

/// Where each ID stands. The first one counts when an ID is there twice.
fn places<'a>(ids: impl Iterator<Item = &'a String>) -> HashMap<String, usize> {
    let mut places = HashMap::with_capacity(ids.size_hint().0);
    for (index, id) in ids.enumerate() {
        places.entry(id.clone()).or_insert(index);
    }
    places
}

/// Problems first, then by name.
pub fn sort_devices(nodes: &mut [NodeRecord]) {
    nodes.sort_by(|a, b| {
        let status = |node: &NodeSummary| DeviceStatus::parse(&node.status);
        (status(a), &a.name, &a.asset_id).cmp(&(status(b), &b.name, &b.asset_id))
    });
}

fn sort_alerts(alerts: &mut [AlertRecord]) {
    alerts.sort_by(|a, b| {
        b.active
            .cmp(&a.active)
            .then_with(|| a.acknowledged.cmp(&b.acknowledged))
            .then_with(|| b.updated_unix.cmp(&a.updated_unix))
            .then_with(|| a.asset_name.cmp(&b.asset_name))
            .then_with(|| a.asset_id.cmp(&b.asset_id))
    });
}

#[cfg(test)]
mod tests;
