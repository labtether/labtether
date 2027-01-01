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
    /// The name of the target, what was asked, or why it failed.
    pub summary: Option<String>,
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
            summary: value.summary,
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
