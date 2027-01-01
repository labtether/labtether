//! Pure client state machines for the LabTether desktop app (zero GPUI dependency).

mod access;
mod admin_ui;
pub mod agent_updates;
mod alert_rules;
mod automation_ui;
mod confirmation;
mod connection;
mod device_action;
mod device_kind;
mod device_view;
mod devices;
pub mod docker;
pub mod files;
mod fleet_map;
pub mod forms;
mod hub_action;
pub mod incidents;
mod infra;
mod logs;
mod notifications;
mod pages;
mod palette;
mod qr;
mod rights;
mod rows;
mod settings;
mod sign_in_action;
mod status;
mod topology;

use std::collections::HashMap;

use docker::OpenDockerForm;
use files::FileDialog;
use forms::OpenForm;
use incidents::{IncidentDialog, IncidentsState};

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
pub use confirmation::Confirmation;
pub use connection::{
    ConnectError, ConnectField, ConnectForm, ConnectStep, ConnectionState, HubFailure, SignInWay,
    complete_hub_address, hub_address, hub_name, pem_from_text,
};
pub use device_action::{DeviceAction, ServiceVerb};
pub use device_kind::DeviceKind;
pub use device_view::{
    DevicePart, DeviceQuery, DeviceView, HistoryWindow, PartContent, PartData, PartQuery,
    ProcessSort, ServiceState, TextFilter, format_byte_size, service_state,
};
pub use devices::DeviceFilter;
pub use fleet_map::{Cluster, FleetMap, MapLink};
pub use hub_action::{ContainerAction, GroupWindowKind, HubAction, PowerAction, Target};
pub use infra::{
    ContainerHostItem, ContainerItem, GroupItem, GroupWindow, InfraState, ListFilter,
    ServiceFilter, ServiceItem, SilenceItem,
};
pub use labtether_client_core::agent_updates::AgentUpdates;
pub use labtether_client_core::connections::{
    ConnectionKind, ConnectionRecord, ConnectionTest, GuestAction, StorageVolume,
};
pub use labtether_client_core::device_details;
pub use labtether_client_core::hub_records::{AlertRecord, NodeMetrics, NodeRecord, RuleBreach};
pub use labtether_client_core::notifications::{
    AlertLevel, ChannelKind, ChannelRecord, DeliveryRecord, MailSecurity, Notifications,
};
pub use labtether_client_core::record_edits::{Percent, StepRecord};
pub use labtether_client_core::{AlertSummary, NodeSummary, cron};
pub use logs::{DEFAULT_LOG_MAX_ROWS, LogFilter, LogLevelFilter, LogRow, LogStreamState};
pub use notifications::{MAX_VISIBLE_TOASTS, NotificationState, ToastItem, ToastLevel};
pub use pages::{Page, Section};
pub use palette::{CommandPaletteState, PaletteEntry, PaletteTarget, PaletteUiEvent};
pub use qr::{QrBar, QrPicture, qr_picture};
pub use rights::{Rights, SignInKind};
pub use rows::{RowFilter, Rows};
pub use settings::{SettingsDraft, validate_hub_url};
pub use sign_in_action::SignInAction;
pub use status::{ContainerStatus, DeviceStatus, HealthStatus, platform_label, title_case};
pub use topology::{Link, Relation, Topology, TopologyEdge, TreeRow};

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
    /// A container, a stack, or removing one.
    Docker(Box<OpenDockerForm>),
    /// Opens or changes an incident.
    Incident(Box<IncidentDialog>),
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
    pub incidents: IncidentsState,
    pub automation: AutomationUiState,
    pub admin: AdminUiState,
    /// Where the Hub sends alerts, and what it sent. `None` until the Hub has said it.
    pub channels: Option<Notifications>,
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
            incidents: IncidentsState::default(),
            automation: AutomationUiState::default(),
            admin: AdminUiState::default(),
            channels: None,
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
        self.incidents = fresh.incidents;
        self.automation = fresh.automation;
        self.admin = fresh.admin;
        self.channels = None;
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
        if let HubAction::SignIn(action) = action
            && !action.is_own()
            && is_me(&action.target().id)
        {
            // The Security page has these for a person's own account.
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

    /// [`Rights::may_open`]. Every page while the Hub has not said who this is.
    fn may_open(&self, page: Page) -> bool {
        self.rights.as_ref().is_none_or(|me| me.may_open(page))
    }

    /// The pages that the menus lead to.
    pub fn open_pages(&self) -> Vec<Page> {
        let mut pages = Page::ALL.to_vec();
        pages.retain(|&page| self.may_open(page));
        pages
    }

    /// The pages of a sidebar entry that open for this person. An entry without any is left out.
    pub fn open_pages_of(&self, section: &Section) -> Vec<Page> {
        let mut pages = section.pages.to_vec();
        pages.retain(|&page| self.may_open(page));
        pages
    }

    pub fn palette_event(&mut self, event: PaletteUiEvent) -> Option<PaletteTarget> {
        let pages = self.open_pages();
        self.palette.apply_event(event, &pages, &self.nodes)
    }

    /// Looks up the entries of the palette again, after the devices or the rights changed.
    pub fn refresh_palette(&mut self) {
        if self.palette.open {
            let pages = self.open_pages();
            self.palette.refresh(&pages, &self.nodes);
        }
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

pub fn sort_alerts(alerts: &mut [AlertRecord]) {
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
