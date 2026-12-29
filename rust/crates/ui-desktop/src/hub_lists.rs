//! The lists of the Hub besides devices and alerts: where each one comes from, which page shows
//! it, and what the Hub answered.

use labtether_client_core::admin::{ApiKeySummary, EnrollmentTokenSummary, UserSummary};
use labtether_client_core::agent_updates::AgentUpdates;
use labtether_client_core::connections::{ConnectionRecord, StorageVolume};
use labtether_client_core::consoles::ConsoleRecord;
use labtether_client_core::docker_hosts::DockerHostRecord;
use labtether_client_core::endpoints::{
    AlertSilenceSummary, AuditEventSummary, LogEntrySummary, WhoAmIResponse, audit_events_path,
    logs_path,
};
use labtether_client_core::enrollment::DeviceCredentialSummary;
use labtether_client_core::fleet_records::{ActionRecord, GroupRecord, ScheduleRecord};
use labtether_client_core::hub_calls::SetupStatus;
use labtether_client_core::hub_records::{
    ContainerHostRecord, ContainerRecord, EdgeRecord, HealthCheckRecord, WebServiceRecord,
    WebhookRecord,
};
use labtether_client_core::notifications::{NOTIFICATIONS_PATH, Notifications};
use labtether_client_core::record_edits::AlertRuleRecord;
use labtether_client_core::recordings::{RECORDINGS_PATH, RecordingList};
use labtether_client_core::sso::SsoSettings;
use labtether_client_core::tailscale::{TAILSCALE_SETTINGS_PATH, TailscaleStatus};
use labtether_client_core::two_factor::{SessionSummary, TwoFactorStatus};
use labtether_client_core::v3_mutations::SecurityPostureDto;
use labtether_client_core::{ClientError, HubClient};
use labtether_ui_state::{LogLevelFilter, Page};
use serde::Deserialize;

use crate::live::REQUEST_TIMEOUT;
use crate::services::LogQuery;
use crate::tasks::time::timeout;

const AUDIT_LINES: u32 = 500;
/// The most that the Hub sends at once.
const LOG_LINES: u32 = 1_000;
const FORBIDDEN: u16 = 403;

/// What became of one list.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum ListAnswer<T> {
    /// Not asked for.
    #[default]
    Skipped,
    /// The same as last time.
    Unchanged,
    New(T),
    Failed,
    /// This person or key may not see it.
    NotAllowed,
}

impl<T> ListAnswer<T> {
    pub(crate) const fn as_new(&self) -> Option<&T> {
        match self {
            Self::New(list) => Some(list),
            _ => None,
        }
    }

    pub(crate) fn into_new(self) -> Option<T> {
        match self {
            Self::New(list) => Some(list),
            _ => None,
        }
    }

    const fn outcome(&self) -> Outcome {
        match self {
            Self::Skipped => Outcome::Skipped,
            Self::Unchanged => Outcome::Unchanged,
            Self::New(_) => Outcome::New,
            Self::Failed => Outcome::Failed,
            Self::NotAllowed => Outcome::NotAllowed,
        }
    }
}

/// A [`ListAnswer`] without the list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Outcome {
    Skipped,
    Unchanged,
    New,
    Failed,
    NotAllowed,
}

/// Some of the lists.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct ListSet(u64);

impl ListSet {
    pub(crate) fn of(lists: &[List]) -> Self {
        Self(lists.iter().fold(0, |bits, &list| bits | 1 << list as u64))
    }

    /// Everything that can change while the app is open.
    pub(crate) fn all() -> Self {
        Self::of(List::ALL).without(Self::of(&[List::CaFingerprint]))
    }

    pub(crate) const fn has(self, list: List) -> bool {
        self.0 & (1 << list as u64) != 0
    }

    pub(crate) const fn with(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    pub(crate) const fn without(self, other: Self) -> Self {
        Self(self.0 & !other.0)
    }

    pub(crate) const fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// The lists that `page` draws.
    pub(crate) fn of_page(page: Page) -> Self {
        Self::of(match page {
            Page::Devices => &[
                List::Groups,
                List::Edges,
                List::Services,
                List::DeviceAccess,
                List::Silences,
                List::Storage,
                List::AgentUpdates,
            ],
            Page::Topology => &[List::Edges],
            Page::Services => &[List::Services],
            Page::Containers => &[List::Containers, List::ContainerHosts, List::DockerHosts],
            Page::Logs => &[List::Logs],
            Page::Alerts => &[List::Silences, List::AlertRules],
            Page::Actions => &[List::Actions, List::Groups],
            Page::Webhooks => &[List::Webhooks],
            Page::Schedules => &[List::Schedules, List::Actions, List::Groups],
            Page::Groups => &[List::Groups],
            Page::Health => &[List::HealthChecks],
            Page::Users => &[List::Users, List::AccountStatus],
            Page::Security => &[
                List::ApiKeys,
                List::EnrollmentTokens,
                List::Posture,
                List::TwoFactor,
                List::Sessions,
                List::SingleSignOn,
            ],
            Page::AuditLog => &[List::Audit, List::Recordings],
            Page::Settings => &[
                List::WhoAmI,
                List::Posture,
                List::Connections,
                List::Consoles,
                List::Tailscale,
                List::Notifications,
                List::Groups,
                List::AgentUpdates,
            ],
            Page::Terminal => &[List::Consoles],
            Page::Dashboard | Page::Files | Page::RemoteView => &[],
        })
    }
}

macro_rules! lists {
    ($($field:ident, $list:ident: $record:ty = $path:expr, $page:expr;)*) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub(crate) enum List {
            $($list,)*
            Logs,
            CaFingerprint,
        }

        impl List {
            const ALL: &[Self] = &[$(Self::$list,)* Self::Logs, Self::CaFingerprint];

            /// The page that says so when this list did not arrive.
            const fn page(self) -> Option<Page> {
                match self {
                    $(Self::$list => $page,)*
                    Self::Logs => Some(Page::Logs),
                    Self::CaFingerprint => None,
                }
            }
        }

        /// What the Hub answered to one round of questions.
        #[derive(Debug, Clone, Default, PartialEq, Eq)]
        pub struct FullSyncSnapshot {
            $(pub $field: ListAnswer<$record>,)*
            pub logs: ListAnswer<Vec<LogEntrySummary>>,
            pub ca_fingerprint: ListAnswer<Option<String>>,
        }

        impl FullSyncSnapshot {
            pub(crate) fn outcomes(&self) -> Vec<(List, Outcome)> {
                vec![
                    $((List::$list, self.$field.outcome()),)*
                    (List::Logs, self.logs.outcome()),
                    (List::CaFingerprint, self.ca_fingerprint.outcome()),
                ]
            }

            pub(crate) fn needs_names(&self) -> bool {
                self.services.as_new().is_some()
                    || self.containers.as_new().is_some()
                    || self.logs.as_new().is_some()
                    || self.actions.as_new().is_some()
                    || self.schedules.as_new().is_some()
                    || self.enrollment_tokens.as_new().is_some()
                    || self.whoami.as_new().is_some()
            }

            pub(crate) fn affects_page(&self, page: Page) -> bool {
                let visible = ListSet::of_page(page).with(ListSet::of(&[
                    List::WhoAmI,
                    List::AccountStatus,
                    List::CaFingerprint,
                ]));
                self.outcomes()
                    .into_iter()
                    .any(|(list, outcome)| outcome != Outcome::Skipped && outcome != Outcome::Unchanged && visible.has(list))
            }
        }

        /// What the Hub called the lists that the pages have. It sends one again only when
        /// that has changed.
        #[derive(Debug, Clone, Default)]
        pub(crate) struct ListTags {
            $($field: Option<String>,)*
            logs: Vec<Option<String>>,
        }

        /// Asks for the `wanted` lists at once. One that fails or takes long does not hold up
        /// the others.
        pub(crate) async fn fetch_lists(
            client: &HubClient,
            tags: &mut ListTags,
            wanted: ListSet,
            logs: Option<&LogQuery>,
        ) -> FullSyncSnapshot {
            $(let $field = read(client, $path, &mut tags.$field, wanted.has(List::$list));)*
            let logs = read_logs(client, logs.filter(|_| wanted.has(List::Logs)), &mut tags.logs);
            let ca_fingerprint = read_ca(client, wanted.has(List::CaFingerprint));
            let ($($field,)* logs, ca_fingerprint) =
                tokio::join!($($field,)* logs, ca_fingerprint);
            FullSyncSnapshot { $($field,)* logs, ca_fingerprint }
        }
    };
}

lists! {
    groups, Groups: Vec<GroupRecord> = "api/v2/groups", Some(Page::Groups);
    edges, Edges: Vec<EdgeRecord> = "api/v2/edges", Some(Page::Topology);
    services, Services: Vec<WebServiceRecord> = "api/v2/web-services", Some(Page::Services);
    containers, Containers: Vec<ContainerRecord> = "api/v2/containers", Some(Page::Containers);
    container_hosts, ContainerHosts: Vec<ContainerHostRecord> = "api/v2/containers/hosts", None;
    docker_hosts, DockerHosts: Vec<DockerHostRecord> = "api/v2/connectors/docker", None;
    connections, Connections: Vec<ConnectionRecord> = "api/v2/connections", None;
    consoles, Consoles: Vec<ConsoleRecord> = "api/v2/consoles", None;
    storage, Storage: Vec<StorageVolume> = "api/v2/storage", None;
    actions, Actions: Vec<ActionRecord> = "api/v2/actions", Some(Page::Actions);
    schedules, Schedules: Vec<ScheduleRecord> = "api/v2/schedules", Some(Page::Schedules);
    webhooks, Webhooks: Vec<WebhookRecord> = "api/v2/webhooks", Some(Page::Webhooks);
    health_checks, HealthChecks: Vec<HealthCheckRecord> = "api/v2/synthetic-checks",
        Some(Page::Health);
    audit, Audit: Vec<AuditEventSummary> = audit_events_path(Some(AUDIT_LINES)),
        Some(Page::AuditLog);
    users, Users: Vec<UserSummary> = "api/v2/users", Some(Page::Users);
    api_keys, ApiKeys: Vec<ApiKeySummary> = "api/v2/api-keys", Some(Page::Security);
    enrollment_tokens, EnrollmentTokens: Vec<EnrollmentTokenSummary> =
        "api/v2/enrollment/tokens", Some(Page::Security);
    device_access, DeviceAccess: Vec<DeviceCredentialSummary> = "api/v2/enrollment/devices", None;
    silences, Silences: Vec<AlertSilenceSummary> = "api/v2/alerts/silences", None;
    alert_rules, AlertRules: Vec<AlertRuleRecord> = "api/v2/alerts/rules", None;
    notifications, Notifications: Notifications = NOTIFICATIONS_PATH, Some(Page::Settings);
    posture, Posture: SecurityPostureDto = "api/v2/security/posture", Some(Page::Security);
    whoami, WhoAmI: WhoAmIResponse = "api/v2/whoami", None;
    agent_updates, AgentUpdates: AgentUpdates = "api/v2/updates/agent", None;
    account_status, AccountStatus: SetupStatus = "api/v2/auth/setup", None;
    two_factor, TwoFactor: TwoFactorStatus = "api/v2/auth/2fa", Some(Page::Security);
    sessions, Sessions: Vec<SessionSummary> = "api/v2/auth/sessions", Some(Page::Security);
    single_sign_on, SingleSignOn: SsoSettings = "api/v2/settings/oidc", Some(Page::Security);
    tailscale, Tailscale: TailscaleStatus = TAILSCALE_SETTINGS_PATH, None;
    recordings, Recordings: RecordingList = RECORDINGS_PATH, None;
}

impl ListTags {
    /// Asks for the log lines in full next time, because the pages may not have the last answer.
    pub(crate) fn forget_logs(&mut self) {
        self.logs.clear();
    }

    /// Rows show names of other records. When those are new, so are the rows.
    pub(crate) fn forget_what_shows(&mut self, news: &FullSyncSnapshot) {
        if news.users.as_new().is_some() {
            if news.audit.as_new().is_none() {
                self.audit = None;
            }
            if news.whoami.as_new().is_none() {
                self.whoami = None;
            }
        }
        let new_groups = news.groups.as_new().is_some();
        if new_groups && news.actions.as_new().is_none() {
            self.actions = None;
        }
        if (new_groups || news.actions.as_new().is_some()) && news.schedules.as_new().is_none() {
            self.schedules = None;
        }
    }
}

impl FullSyncSnapshot {
    /// Whether any list came, or failed to.
    pub(crate) fn has_news(&self) -> bool {
        let quiet = |outcome| matches!(outcome, Outcome::Skipped | Outcome::Unchanged);
        self.outcomes()
            .into_iter()
            .any(|(_, outcome)| !quiet(outcome))
    }

    pub(crate) fn has_new(&self) -> bool {
        !self.with_outcome(Outcome::New).is_empty()
    }

    pub(crate) fn with_outcome(&self, wanted: Outcome) -> ListSet {
        let lists: Vec<List> = self
            .outcomes()
            .into_iter()
            .filter(|(_, outcome)| *outcome == wanted)
            .map(|(list, _)| list)
            .collect();
        ListSet::of(&lists)
    }

    /// The pages this answer says something about, and what: failed when one of their lists
    /// did, and closed when they may see none of them.
    pub(crate) fn pages(&self) -> Vec<(Page, Outcome)> {
        let mut pages: Vec<(Page, Outcome)> = Vec::new();
        for (list, outcome) in self.outcomes() {
            let Some(page) = list.page().filter(|_| outcome != Outcome::Skipped) else {
                continue;
            };
            match pages.iter_mut().find(|(known, _)| *known == page) {
                None => pages.push((page, outcome)),
                Some((_, Outcome::Failed)) => {}
                Some((_, known)) if outcome == Outcome::Failed || *known == Outcome::NotAllowed => {
                    *known = outcome;
                }
                Some(_) => {}
            }
        }
        pages
    }
}

async fn read<T: for<'de> Deserialize<'de>>(
    client: &HubClient,
    path: impl AsRef<str>,
    tag: &mut Option<String>,
    wanted: bool,
) -> ListAnswer<T> {
    if !wanted {
        return ListAnswer::Skipped;
    }
    let answer = timeout(
        REQUEST_TIMEOUT,
        client.read_if_changed(path.as_ref(), tag.as_deref()),
    )
    .await;
    let (list, new_tag) = match answer {
        Ok(Ok(None)) => return ListAnswer::Unchanged,
        Ok(Ok(Some((list, new_tag)))) => (ListAnswer::New(list), new_tag),
        Ok(Err(ClientError::HttpStatus {
            status: FORBIDDEN, ..
        })) => (ListAnswer::NotAllowed, None),
        Ok(Err(_)) | Err(_) => (ListAnswer::Failed, None),
    };
    *tag = new_tag;
    list
}

/// The Hub filters by one level, so warnings and worse take two questions.
async fn read_logs(
    client: &HubClient,
    query: Option<&LogQuery>,
    tags: &mut Vec<Option<String>>,
) -> ListAnswer<Vec<LogEntrySummary>> {
    let Some(query) = query else {
        return ListAnswer::Skipped;
    };
    let levels: &[Option<&str>] = match query.level {
        LogLevelFilter::All => &[None],
        LogLevelFilter::Warn => &[Some("error"), Some("warn")],
        LogLevelFilter::Error => &[Some("error")],
    };
    let ask = async |level: Option<&str>, tag: &mut Option<String>| {
        let path = logs_path(query.asset_id.as_deref(), level, Some(LOG_LINES));
        read::<Vec<LogEntrySummary>>(client, &path, tag, true).await
    };
    tags.resize(levels.len(), None);
    let mut parts = Vec::new();
    for (level, tag) in levels.iter().zip(tags.iter_mut()) {
        parts.push(ask(*level, tag).await);
    }
    if parts.iter().all(|part| *part == ListAnswer::Unchanged) {
        return ListAnswer::Unchanged;
    }
    let mut lines = Vec::new();
    for ((level, tag), mut part) in levels.iter().zip(tags.iter_mut()).zip(parts) {
        if part == ListAnswer::Unchanged {
            // The other half is new, so the whole list goes out again.
            *tag = None;
            part = ask(*level, tag).await;
        }
        match part {
            ListAnswer::New(mut list) => lines.append(&mut list),
            failed => {
                tags.clear();
                return failed;
            }
        }
    }
    ListAnswer::New(lines)
}

async fn read_ca(client: &HubClient, wanted: bool) -> ListAnswer<Option<String>> {
    if !wanted {
        return ListAnswer::Skipped;
    }
    match timeout(REQUEST_TIMEOUT, client.ca_fingerprint()).await {
        Ok(Ok(fingerprint)) => ListAnswer::New(fingerprint),
        Ok(Err(_)) | Err(_) => ListAnswer::Failed,
    }
}
