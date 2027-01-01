//! Everything the running Hub shares between its routes and workers.

use std::collections::BTreeMap;
use std::sync::{Arc, RwLock};

use labtether_hub_core::alerting::AlertingEngine;
use labtether_hub_core::auth::AuthService;
use labtether_hub_core::automation::{JobQueue, ScheduleManager};
use labtether_hub_core::device_alerts::AlertSuppression;
use labtether_hub_core::groups::GroupManager;
use labtether_hub_core::operations::{PowerController, RuntimeSettingsStore, UpdatePlanner};
use labtether_hub_core::secrets::EnrollmentManager;
use labtether_hub_core::telemetry::{SyntheticRegistry, TelemetryStore};
use labtether_hub_core::{HubEngine, TokenRegistry};
use labtether_hub_db::{
    HubStore, InstanceLock, MemoryStore, PersistentStore, PostgresStore, SqliteStore,
};
use tokio::sync::{Mutex as AsyncMutex, RwLock as AsyncRwLock};

use crate::accounts::Accounts;
use crate::agent_access::AgentAccess;
use crate::agent_updates::{AgentUpdateState, Parts as UpdateParts};
use crate::audit_log::AuditLog;
use crate::daemons::collector::CollectorSupervisor;
use crate::data_key::{KeySlot, is_sealed_text};
use crate::demo::{DEFAULT_DEMO_PASSWORD, DemoControl};
use crate::device_logs::DeviceLogs;
use crate::devices::Devices;
use crate::incidents::{FleetView, Incidents};
use crate::notifications::{Notifications, Parts as NotificationParts};
use crate::recordings::Recordings;
use crate::restore_hold::RestoreHold;
use crate::sign_in_limit::{SignInLimit, TrustedProxies};
use crate::topology_edges::TopologyEdges;
use crate::ws_broker::{AgentBroker, RealtimeEventBus, TerminalSessionBroker};
use crate::{
    AdminApiState, AuthApiState, Connections, ConnectorsApiState, Consoles, FilesApiState,
    FleetApiState, McpState, OpsControlState, ParityApiState, PgDomainSummary, PgHubRepos,
    RealtimeApiState, RemoteViewState, StacksApiState, TailscaleManager, V2CompatState, WsApiState,
    apply_builtin_migrations,
};

mod parts;

#[derive(Clone)]
pub struct AppState {
    api_tokens: Arc<TokenRegistry>,
    agent_tokens: Arc<TokenRegistry>,
    engine: Arc<HubEngine>,
    store: Arc<dyn HubStore>,
    pg: Option<Arc<PgHubRepos>>,
    alerting: Arc<RwLock<AlertingEngine>>,
    groups: Arc<RwLock<GroupManager>>,
    schedules: Arc<AsyncRwLock<ScheduleManager>>,
    jobs: Arc<AsyncRwLock<JobQueue>>,
    telemetry: Arc<RwLock<TelemetryStore>>,
    synthetics: Arc<RwLock<SyntheticRegistry>>,
    collector: CollectorSupervisor,
    fleet: FleetApiState,
    admin: AdminApiState,
    auth: AuthApiState,
    connectors: ConnectorsApiState,
    connections: Connections,
    consoles: Consoles,
    tailscale: TailscaleManager,
    realtime: RealtimeApiState,
    remote_view: RemoteViewState,
    ops_control: OpsControlState,
    files: FilesApiState,
    stacks: StacksApiState,
    v2_compat: V2CompatState,
    ws: WsApiState,
    mcp: McpState,
    parity: ParityApiState,
    notifications: Notifications,
    agent_updates: AgentUpdateState,
    events: RealtimeEventBus,
    access: AgentAccess,
    accounts: Accounts,
    audit: AuditLog,
    devices: Devices,
    edges: TopologyEdges,
    incidents: Incidents,
    recordings: Recordings,
    key: KeySlot,
    restore_hold: RestoreHold,
    instance_lock: Arc<AsyncMutex<Option<InstanceLock>>>,
    trusted_proxies: TrustedProxies,
    demo: DemoControl,
    started_unix: i64,
    applied_migrations: Arc<BTreeMap<u32, String>>,
}

impl Default for AppState {
    fn default() -> Self {
        Self::with_tokens("", "")
    }
}

impl AppState {
    pub fn with_tokens(api_token: &str, agent_token: &str) -> Self {
        Self::with_store(Arc::new(MemoryStore::new()), api_token, agent_token)
    }

    pub fn with_store(store: Arc<dyn HubStore>, api_token: &str, agent_token: &str) -> Self {
        Self::with_store_and_tls(store, api_token, agent_token, true, true)
    }

    pub fn with_store_and_tls(
        store: Arc<dyn HubStore>,
        api_token: &str,
        agent_token: &str,
        tls_enabled: bool,
        strict_pq: bool,
    ) -> Self {
        Self::build(store, None, api_token, agent_token, tls_enabled, strict_pq)
    }

    /// Constructs Hub state backed by a migrated [`PersistentStore`] (SQLite or PostgreSQL).
    pub fn with_database(
        store: PersistentStore,
        api_token: &str,
        agent_token: &str,
        tls_enabled: bool,
        strict_pq: bool,
    ) -> Self {
        let repos = Arc::new(PgHubRepos::from_persistent(&store));
        Self::build(
            store.into_hub_store(),
            Some(repos),
            api_token,
            agent_token,
            tls_enabled,
            strict_pq,
        )
    }

    fn build(
        store: Arc<dyn HubStore>,
        pg: Option<Arc<PgHubRepos>>,
        api_token: &str,
        agent_token: &str,
        tls_enabled: bool,
        strict_pq: bool,
    ) -> Self {
        let applied_migrations =
            apply_builtin_migrations().expect("built-in hub migrations must plan cleanly");
        let api_tokens = Arc::new(TokenRegistry::default());
        let agent_tokens = Arc::new(TokenRegistry::default());
        if !api_token.is_empty() {
            api_tokens.allow(api_token);
        }
        if !agent_token.is_empty() {
            agent_tokens.allow(agent_token);
        }

        let alerting = Arc::new(RwLock::new(AlertingEngine::new()));
        let groups = Arc::new(RwLock::new(GroupManager::new()));
        let engine = Arc::new(
            HubEngine::with_store_and_tokens(
                Arc::clone(&store),
                Arc::clone(&api_tokens),
                Arc::clone(&agent_tokens),
            )
            .with_suppression(AlertSuppression::new(
                Arc::clone(&groups),
                Arc::clone(&alerting),
            )),
        );
        let schedules = Arc::new(AsyncRwLock::new(ScheduleManager::checked_by_devices()));
        let jobs = Arc::new(AsyncRwLock::new(JobQueue::default()));
        let telemetry = Arc::new(RwLock::new(TelemetryStore::default()));
        let synthetics = Arc::new(RwLock::new(SyntheticRegistry::default()));
        let collector = CollectorSupervisor::new(Arc::clone(&store), Arc::clone(&telemetry))
            .with_synthetics(Arc::clone(&synthetics));

        let events = RealtimeEventBus::default();
        let agents = Arc::new(AgentBroker::new(Arc::new(events.clone())));
        let terminals = Arc::new(TerminalSessionBroker::default());

        let audit = AuditLog::new(pg.clone());
        let auth_service = Arc::new(RwLock::new(AuthService::new()));
        let enrollment = Arc::new(RwLock::new(EnrollmentManager::new()));
        let accounts = Accounts::new(Arc::clone(&auth_service), pg.clone(), audit.clone());
        let limit = SignInLimit::new(audit.clone());
        let access = AgentAccess::new(
            Arc::clone(&agent_tokens),
            Arc::clone(&enrollment),
            Arc::clone(&store),
            pg.clone(),
            audit.clone(),
            limit.clone(),
        )
        .with_groups(Arc::clone(&groups));
        let (key, restore_hold) = (KeySlot::default(), RestoreHold::default());
        let instance_lock: Arc<AsyncMutex<Option<InstanceLock>>> = Arc::default();
        let devices = Devices::new(Arc::clone(&agents), Arc::clone(&store));
        let edges = TopologyEdges::new(pg.clone()).with_inventory(collector.inventory().clone());
        let connections = Connections::new(
            Arc::clone(&api_tokens),
            pg.clone(),
            audit.clone(),
            key.clone(),
            collector.clone(),
            Arc::clone(&groups),
        );

        let fleet =
            FleetApiState::with_store_and_tokens(Some(Arc::clone(&store)), Arc::clone(&api_tokens))
                .with_pg(pg.clone())
                .with_live_managers(Arc::clone(&groups), Arc::clone(&schedules))
                .with_alerting(Arc::clone(&alerting))
                .with_devices(devices.clone(), audit.clone(), edges.clone())
                .with_key_and_hold(key.clone(), restore_hold.clone())
                .with_accounts(accounts.clone())
                .with_instance_lock(Arc::clone(&instance_lock));
        let admin = AdminApiState::new(Arc::clone(&store), api_token)
            .with_tokens_and_pg(
                Arc::clone(&api_tokens),
                pg.clone(),
                Arc::clone(&alerting),
                accounts.clone(),
            )
            .with_fleet(fleet.clone());
        let demo = DemoControl::default();
        let connectors = ConnectorsApiState::with_tokens(Arc::clone(&api_tokens))
            .with_pg(pg.clone())
            .with_audit(audit.clone())
            .with_docker_hosts(collector.clone(), key.clone())
            .with_connections(connections.clone());
        let settings = Arc::new(RwLock::new(RuntimeSettingsStore::default()));
        let recordings = Recordings::new(
            pg.as_ref(),
            key.clone(),
            Arc::clone(&settings),
            devices.clone(),
            audit.clone(),
            Arc::clone(&api_tokens),
        );
        let realtime = RealtimeApiState::new(
            Arc::clone(&api_tokens),
            Arc::clone(&agents),
            Arc::clone(&terminals),
        )
        .with_audit(audit.clone())
        .with_devices(devices.clone())
        .with_recordings(recordings.clone());
        let consoles = Consoles::new(pg.clone(), key.clone(), realtime.clone());
        let tailscale = TailscaleManager::new(Arc::clone(&api_tokens), audit.clone());
        let remote_view =
            RemoteViewState::new(Arc::clone(&api_tokens), Arc::clone(&agents), audit.clone())
                .with_recordings(recordings.clone());
        let ops_control = OpsControlState::new(
            Arc::clone(&api_tokens),
            Arc::new(RwLock::new(PowerController::default())),
            settings,
            Arc::new(RwLock::new(UpdatePlanner::default())),
            Arc::clone(&groups),
            Arc::clone(&agents),
        )
        .with_pg(pg.clone())
        .with_devices_and_audit(devices.clone(), audit.clone())
        .with_key(key.clone())
        .with_fleet(fleet.clone());
        let files = FilesApiState::new(
            Arc::clone(&api_tokens),
            Arc::clone(&agents),
            devices.clone(),
            audit.clone(),
        );
        let stacks = StacksApiState::new(
            Arc::clone(&api_tokens),
            Arc::clone(&agents),
            devices.clone(),
            audit.clone(),
            connectors.clone(),
        );
        let v2_compat = V2CompatState::with_tokens_and_tls_posture(
            Arc::clone(&api_tokens),
            tls_enabled,
            strict_pq,
        )
        .with_pg(pg.clone())
        .with_audit(audit.clone())
        .with_live_data(connectors.clone(), edges.clone())
        .with_devices(devices.clone())
        .with_alerting(engine.suppression().clone(), events.clone());
        let ws = WsApiState::new(
            Arc::clone(&api_tokens),
            Arc::clone(&agent_tokens),
            Arc::clone(&agents),
            terminals,
            events.clone(),
            Arc::clone(&store),
        )
        .with_access_and_engine(access.clone(), Arc::clone(&engine))
        .with_recordings(recordings.clone())
        .with_logs(DeviceLogs::new(admin.clone()));
        let mcp = McpState::new(Arc::clone(&store), api_token)
            .with_tokens(Arc::clone(&api_tokens))
            .with_audit(audit.clone());
        let parity = ParityApiState::new(
            Arc::clone(&api_tokens),
            Arc::clone(&store),
            Arc::clone(&agents),
            connectors.clone(),
            v2_compat.clone(),
            tls_enabled,
            strict_pq,
        )
        .with_pg(pg.clone())
        .with_devices(devices.clone())
        .with_audit(audit.clone())
        .with_fleet(fleet.clone());
        let notifications = Notifications::new(NotificationParts {
            pg: pg.clone(),
            key: key.clone(),
            audit: audit.clone(),
            store: Arc::clone(&store),
            suppression: engine.suppression().clone(),
            groups: Arc::clone(&groups),
            accounts: accounts.clone(),
            hold: restore_hold.clone(),
            relay: parity.push_relay().cloned(),
            health_checks: v2_compat.clone(),
        });
        let parity = parity.with_notifications(notifications.clone());
        let auth = AuthApiState::with_components(Arc::clone(&api_tokens), auth_service, enrollment)
            .with_pg(pg.clone())
            .with_accounts_and_agents(accounts.clone(), agents)
            .with_limit(limit)
            .with_key(key.clone())
            .with_account_cleanup(fleet.clone(), notifications.clone(), parity.clone())
            .with_demo(demo.clone());
        let agent_updates = AgentUpdateState::new(UpdateParts {
            api_tokens: Arc::clone(&api_tokens),
            access: access.clone(),
            devices: devices.clone(),
            engine: Arc::clone(&engine),
            audit: audit.clone(),
            fleet: fleet.clone(),
            ops: ops_control.clone(),
        });
        let fleet_view = FleetView {
            store: Arc::clone(&store),
            groups: Arc::clone(&groups),
            edges: edges.clone(),
            suppression: engine.suppression().clone(),
        };
        let incidents = Incidents::new(
            pg.as_ref(),
            fleet_view,
            audit.clone(),
            Arc::clone(&api_tokens),
        );

        Self {
            api_tokens,
            agent_tokens,
            engine,
            store,
            pg,
            alerting,
            groups,
            schedules,
            jobs,
            telemetry,
            synthetics,
            collector,
            fleet,
            admin,
            auth,
            connectors,
            connections,
            consoles,
            tailscale,
            realtime,
            remote_view,
            ops_control,
            files,
            stacks,
            v2_compat,
            ws,
            mcp,
            parity,
            notifications,
            agent_updates,
            events,
            access,
            accounts,
            audit,
            devices,
            edges,
            incidents,
            recordings,
            key,
            restore_hold,
            instance_lock,
            trusted_proxies: TrustedProxies::default(),
            demo,
            started_unix: labtether_hub_db::unix_now(),
            applied_migrations: Arc::new(applied_migrations),
        }
    }

    /// Enables read-only demo mode and seeds the in-memory sample homelab fleet.
    pub async fn enable_demo_mode(&self, password: Option<&str>) -> Result<(), String> {
        let password = password
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .unwrap_or(DEFAULT_DEMO_PASSWORD);
        self.demo.set_enabled(true);
        self.parity.set_demo_mode(true);
        crate::demo::seed::seed_demo_hub(self, password).await
    }

    /// Returns whether this Hub runs in read-only demo mode (`LABTETHER_DEMO_MODE=true`).
    pub fn is_demo_mode(&self) -> bool {
        self.demo.is_enabled()
    }

    /// Hydrates all sub-routers and shared domain managers from PostgreSQL on startup.
    pub async fn hydrate_from_postgres(&self) -> Result<PgDomainSummary, String> {
        if self.pg.is_none() {
            return Ok(PgDomainSummary::default());
        }
        self.audit.hydrate_from_pg().await?;
        self.edges.hydrate_from_pg().await?;
        self.incidents.hydrate_from_pg().await?;
        self.recordings.hydrate_from_pg().await?;
        self.fleet.hydrate_from_pg().await?;
        self.admin.hydrate_from_pg().await?;
        self.auth.hydrate_from_pg().await?;
        self.connectors.hydrate_from_pg().await?;
        self.connections.hydrate_from_pg().await?;
        self.consoles.hydrate_from_pg().await?;
        self.connectors.recover_pending_swaps().await;
        self.ops_control.hydrate_from_pg().await?;
        self.v2_compat.hydrate_from_pg().await?;
        self.notifications.hydrate_from_pg().await?;
        self.parity.hydrate_from_pg().await?;
        Ok(self.hydrated_domain_summary())
    }

    /// Whether the database holds something that only the Hub's own key opens.
    pub async fn has_encrypted_credentials(&self) -> Result<bool, String> {
        let Some(pg) = &self.pg else {
            return Ok(false);
        };
        let secrets = pg.secrets.list_secret_metadata().await;
        if !secrets.map_err(|err| err.to_string())?.is_empty() {
            return Ok(true);
        }
        if self.recordings.exist().await? {
            return Ok(true);
        }
        let webhooks = pg.automation.list_webhooks().await;
        let webhooks = webhooks.map_err(|err| err.to_string())?;
        Ok(webhooks
            .iter()
            .any(|w| is_sealed_text(&w.secret_ciphertext)))
    }

    pub fn restore_hold(&self) -> &RestoreHold {
        &self.restore_hold
    }

    /// Configures trusted reverse-proxy IPs/CIDRs used for sign-in rate limiting.
    pub fn with_trusted_proxies(mut self, proxies: TrustedProxies) -> Self {
        self.trusted_proxies = proxies;
        self
    }

    pub fn trusted_proxies(&self) -> &TrustedProxies {
        &self.trusted_proxies
    }

    /// Attaches the single-instance lock held for this Hub's lifetime (SQLite or PostgreSQL).
    pub async fn attach_instance_lock(&self, lock: impl Into<InstanceLock>) {
        *self.instance_lock.lock().await = Some(lock.into());
    }

    /// Releases the attached PostgreSQL instance lock, if still held.
    pub async fn release_instance_lock(&self) {
        if let Some(lock) = self.instance_lock.lock().await.take() {
            lock.release().await;
        }
    }

    pub fn applied_migrations(&self) -> &BTreeMap<u32, String> {
        &self.applied_migrations
    }

    /// Revokes an agent bearer token across both HTTP heartbeats and `/api/v2/agents/ws`.
    pub fn revoke_agent_token(&self, token: &str) {
        self.agent_tokens.revoke(token);
    }
}
