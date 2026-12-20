//! UniFFI record types mirroring `labtether_client_core::endpoints` DTOs.

use labtether_client_core::endpoints::{
    ActionSummary, AuditEventSummary, ContainerSummary, GroupSummary, HealthCheckSummary,
    LogEntrySummary, ScheduleSummary, ServiceSummary, WhoAmIResponse,
};

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct MobileGroup {
    pub id: String,
    pub name: String,
    pub slug: String,
    pub parent_group_id: Option<String>,
    pub sort_order: i32,
    pub node_count: u32,
    pub updated_unix: i64,
}

impl From<GroupSummary> for MobileGroup {
    fn from(value: GroupSummary) -> Self {
        Self {
            id: value.id,
            name: value.name,
            slug: value.slug,
            parent_group_id: value.parent_group_id,
            sort_order: value.sort_order,
            node_count: value.node_count,
            updated_unix: value.updated_unix,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct MobileService {
    pub id: String,
    pub name: String,
    pub category: String,
    pub status: String,
    pub host_asset_id: String,
    pub url: Option<String>,
}

impl From<ServiceSummary> for MobileService {
    fn from(value: ServiceSummary) -> Self {
        Self {
            id: value.id,
            name: value.name,
            category: value.category,
            status: value.status,
            host_asset_id: value.host_asset_id,
            url: value.url,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct MobileContainer {
    pub id: String,
    pub host_asset_id: String,
    pub name: String,
    pub image: String,
    pub state: String,
    pub status: String,
    pub ports: Vec<String>,
}

impl From<ContainerSummary> for MobileContainer {
    fn from(value: ContainerSummary) -> Self {
        Self {
            id: value.id,
            host_asset_id: value.host_asset_id,
            name: value.name,
            image: value.image,
            state: value.state,
            status: value.status,
            ports: value.ports,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct MobileLogEntry {
    pub id: String,
    pub asset_id: String,
    pub source: String,
    pub level: String,
    pub message: String,
    pub timestamp_unix: i64,
}

impl From<LogEntrySummary> for MobileLogEntry {
    fn from(value: LogEntrySummary) -> Self {
        Self {
            id: value.id,
            asset_id: value.asset_id,
            source: value.source,
            level: value.level,
            message: value.message,
            timestamp_unix: value.timestamp_unix,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct MobileAction {
    pub id: String,
    pub name: String,
    pub description: Option<String>,
    pub step_count: u32,
    pub targets: Vec<String>,
    pub created_by: String,
}

impl From<ActionSummary> for MobileAction {
    fn from(value: ActionSummary) -> Self {
        Self {
            id: value.id,
            name: value.name,
            description: value.description,
            step_count: value.step_count,
            targets: value.targets,
            created_by: value.created_by,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct MobileSchedule {
    pub id: String,
    pub name: String,
    pub cron_expr: String,
    pub targets: Vec<String>,
    pub enabled: bool,
    pub last_run_unix: Option<i64>,
    pub next_run_unix: Option<i64>,
    pub last_run_status: Option<String>,
}

impl From<ScheduleSummary> for MobileSchedule {
    fn from(value: ScheduleSummary) -> Self {
        Self {
            id: value.id,
            name: value.name,
            cron_expr: value.cron_expr,
            targets: value.targets,
            enabled: value.enabled,
            last_run_unix: value.last_run_unix,
            next_run_unix: value.next_run_unix,
            last_run_status: value.last_run_status,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct MobileAuditEvent {
    pub id: String,
    pub kind: String,
    pub actor_id: Option<String>,
    pub target: Option<String>,
    pub decision: Option<String>,
    pub timestamp_unix: i64,
}

impl From<AuditEventSummary> for MobileAuditEvent {
    fn from(value: AuditEventSummary) -> Self {
        Self {
            id: value.id,
            kind: value.kind,
            actor_id: value.actor_id,
            target: value.target,
            decision: value.decision,
            timestamp_unix: value.timestamp_unix,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct MobileHealthCheck {
    pub id: String,
    pub name: String,
    pub check_type: String,
    pub target: String,
    pub interval_seconds: u32,
    pub enabled: bool,
    pub last_status: Option<String>,
    pub last_run_unix: Option<i64>,
}

impl From<HealthCheckSummary> for MobileHealthCheck {
    fn from(value: HealthCheckSummary) -> Self {
        Self {
            id: value.id,
            name: value.name,
            check_type: value.check_type,
            target: value.target,
            interval_seconds: value.interval_seconds,
            enabled: value.enabled,
            last_status: value.last_status,
            last_run_unix: value.last_run_unix,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct MobileWhoAmI {
    pub user_id: String,
    pub role: String,
    pub auth_type: String,
    pub key_id: Option<String>,
    pub scopes: Vec<String>,
    pub allowed_assets: Vec<String>,
}

impl From<WhoAmIResponse> for MobileWhoAmI {
    fn from(value: WhoAmIResponse) -> Self {
        Self {
            user_id: value.user_id,
            role: value.role,
            auth_type: value.auth_type,
            key_id: value.key_id,
            scopes: value.scopes,
            allowed_assets: value.allowed_assets,
        }
    }
}

#[cfg(test)]
mod tests {
    use labtether_client_core::endpoints::{
        ActionSummary, AuditEventSummary, ContainerSummary, GroupSummary, HealthCheckSummary,
        LogEntrySummary, ScheduleSummary, ServiceSummary, WhoAmIResponse,
    };

    use super::{
        MobileAction, MobileAuditEvent, MobileContainer, MobileGroup, MobileHealthCheck,
        MobileLogEntry, MobileSchedule, MobileService, MobileWhoAmI,
    };

    /// Risk: dropping or swapping a field across FFI `From` conversions corrupts data shown
    /// in the iOS app.
    #[test]
    fn from_conversions_preserve_all_fields() {
        let group = MobileGroup::from(GroupSummary {
            id: "grp-1".to_owned(),
            name: "Core".to_owned(),
            slug: "core".to_owned(),
            parent_group_id: Some("grp-root".to_owned()),
            sort_order: 2,
            node_count: 5,
            updated_unix: 1_700_000_001,
        });
        assert_eq!(group.id, "grp-1");
        assert_eq!(group.name, "Core");
        assert_eq!(group.slug, "core");
        assert_eq!(group.parent_group_id.as_deref(), Some("grp-root"));
        assert_eq!(group.sort_order, 2);
        assert_eq!(group.node_count, 5);
        assert_eq!(group.updated_unix, 1_700_000_001);

        let service = MobileService::from(ServiceSummary {
            id: "svc-1".to_owned(),
            name: "Proxy".to_owned(),
            category: "Network".to_owned(),
            status: "online".to_owned(),
            host_asset_id: "node-01".to_owned(),
            url: Some("https://proxy.example.test".to_owned()),
        });
        assert_eq!(service.id, "svc-1");
        assert_eq!(service.name, "Proxy");
        assert_eq!(service.category, "Network");
        assert_eq!(service.status, "online");
        assert_eq!(service.host_asset_id, "node-01");
        assert_eq!(service.url.as_deref(), Some("https://proxy.example.test"));

        let container = MobileContainer::from(ContainerSummary {
            id: "ctr-1".to_owned(),
            host_asset_id: "node-01".to_owned(),
            name: "caddy".to_owned(),
            image: "caddy:2".to_owned(),
            state: "running".to_owned(),
            status: "Up 2 days".to_owned(),
            ports: vec!["443/tcp".to_owned()],
        });
        assert_eq!(container.id, "ctr-1");
        assert_eq!(container.host_asset_id, "node-01");
        assert_eq!(container.name, "caddy");
        assert_eq!(container.image, "caddy:2");
        assert_eq!(container.state, "running");
        assert_eq!(container.status, "Up 2 days");
        assert_eq!(container.ports, vec!["443/tcp".to_owned()]);

        let log = MobileLogEntry::from(LogEntrySummary {
            id: "log-1".to_owned(),
            asset_id: "node-01".to_owned(),
            source: "systemd".to_owned(),
            level: "warn".to_owned(),
            message: "high latency".to_owned(),
            timestamp_unix: 1_700_000_004,
        });
        assert_eq!(log.id, "log-1");
        assert_eq!(log.asset_id, "node-01");
        assert_eq!(log.source, "systemd");
        assert_eq!(log.level, "warn");
        assert_eq!(log.message, "high latency");
        assert_eq!(log.timestamp_unix, 1_700_000_004);

        let action = MobileAction::from(ActionSummary {
            id: "act-1".to_owned(),
            name: "Reload proxy".to_owned(),
            description: Some("Reload config".to_owned()),
            step_count: 3,
            targets: vec!["node-01".to_owned(), "node-02".to_owned()],
            created_by: "demo-user".to_owned(),
        });
        assert_eq!(action.id, "act-1");
        assert_eq!(action.name, "Reload proxy");
        assert_eq!(action.description.as_deref(), Some("Reload config"));
        assert_eq!(action.step_count, 3);
        assert_eq!(
            action.targets,
            vec!["node-01".to_owned(), "node-02".to_owned()]
        );
        assert_eq!(action.created_by, "demo-user");

        let schedule = MobileSchedule::from(ScheduleSummary {
            id: "sch-1".to_owned(),
            name: "Nightly backup".to_owned(),
            cron_expr: "0 2 * * *".to_owned(),
            targets: vec!["node-01".to_owned()],
            enabled: true,
            last_run_unix: Some(1_700_000_006),
            next_run_unix: Some(1_700_086_406),
            last_run_status: Some("succeeded".to_owned()),
        });
        assert_eq!(schedule.id, "sch-1");
        assert_eq!(schedule.name, "Nightly backup");
        assert_eq!(schedule.cron_expr, "0 2 * * *");
        assert_eq!(schedule.targets, vec!["node-01".to_owned()]);
        assert!(schedule.enabled);
        assert_eq!(schedule.last_run_unix, Some(1_700_000_006));
        assert_eq!(schedule.next_run_unix, Some(1_700_086_406));
        assert_eq!(schedule.last_run_status.as_deref(), Some("succeeded"));

        let audit = MobileAuditEvent::from(AuditEventSummary {
            id: "aud-1".to_owned(),
            kind: "action.run".to_owned(),
            actor_id: Some("demo-user".to_owned()),
            target: Some("node-01".to_owned()),
            decision: Some("allowed".to_owned()),
            timestamp_unix: 1_700_000_007,
        });
        assert_eq!(audit.id, "aud-1");
        assert_eq!(audit.kind, "action.run");
        assert_eq!(audit.actor_id.as_deref(), Some("demo-user"));
        assert_eq!(audit.target.as_deref(), Some("node-01"));
        assert_eq!(audit.decision.as_deref(), Some("allowed"));
        assert_eq!(audit.timestamp_unix, 1_700_000_007);

        let check = MobileHealthCheck::from(HealthCheckSummary {
            id: "chk-1".to_owned(),
            name: "Hub HTTP".to_owned(),
            check_type: "http".to_owned(),
            target: "https://hub.example.test/healthz".to_owned(),
            interval_seconds: 60,
            enabled: false,
            last_status: None,
            last_run_unix: None,
        });
        assert_eq!(check.id, "chk-1");
        assert_eq!(check.name, "Hub HTTP");
        assert_eq!(check.check_type, "http");
        assert_eq!(check.target, "https://hub.example.test/healthz");
        assert_eq!(check.interval_seconds, 60);
        assert!(!check.enabled);
        assert!(check.last_status.is_none());
        assert!(check.last_run_unix.is_none());

        let whoami = MobileWhoAmI::from(WhoAmIResponse {
            user_id: "demo-user".to_owned(),
            role: "admin".to_owned(),
            auth_type: "api_key".to_owned(),
            key_id: Some("key-1".to_owned()),
            scopes: vec!["assets:read".to_owned()],
            allowed_assets: vec!["node-01".to_owned()],
        });
        assert_eq!(whoami.user_id, "demo-user");
        assert_eq!(whoami.role, "admin");
        assert_eq!(whoami.auth_type, "api_key");
        assert_eq!(whoami.key_id.as_deref(), Some("key-1"));
        assert_eq!(whoami.scopes, vec!["assets:read".to_owned()]);
        assert_eq!(whoami.allowed_assets, vec!["node-01".to_owned()]);
    }
}
