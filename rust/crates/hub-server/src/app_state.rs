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
use labtether_hub_db::{HubStore, MemoryStore, PostgresStore};
use tokio::sync::RwLock as AsyncRwLock;

use crate::accounts::Accounts;
use crate::agent_access::AgentAccess;
use crate::agent_updates::{AgentUpdateState, Parts as UpdateParts};
use crate::audit_log::AuditLog;
use crate::daemons::collector::CollectorSupervisor;
use crate::data_key::{KeySlot, is_sealed_text};
use crate::devices::Devices;
use crate::notifications::{Notifications, Parts as NotificationParts};
use crate::restore_hold::RestoreHold;
use crate::sign_in_limit::SignInLimit;
use crate::topology_edges::TopologyEdges;
use crate::ws_broker::{AgentBroker, RealtimeEventBus, TerminalSessionBroker};
use crate::{
    AdminApiState, AuthApiState, Connections, ConnectorsApiState, FilesApiState, FleetApiState,
    McpState, OpsControlState, ParityApiState, PgDomainSummary, PgHubRepos, RealtimeApiState,
    RemoteViewState, StacksApiState, V2CompatState, WsApiState, apply_builtin_migrations,
};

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
    key: KeySlot,
    restore_hold: RestoreHold,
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

    /// Constructs Hub state backed by a migrated [`PostgresStore`] and shared [`PgHubRepos`].
    pub fn with_postgres(
        pg_store: Arc<PostgresStore>,
        api_token: &str,
        agent_token: &str,
        tls_enabled: bool,
        strict_pq: bool,
    ) -> Self {
        let repos = Arc::new(PgHubRepos::from_store(&pg_store));
        let store: Arc<dyn HubStore> = pg_store;
        Self::build(
            store,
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
                .with_key_and_hold(key.clone(), restore_hold.clone());
        let admin = AdminApiState::new(Arc::clone(&store), api_token).with_tokens_and_pg(
            Arc::clone(&api_tokens),
            pg.clone(),
            Arc::clone(&alerting),
            accounts.clone(),
        );
        let auth = AuthApiState::with_components(Arc::clone(&api_tokens), auth_service, enrollment)
            .with_pg(pg.clone())
            .with_accounts_and_agents(accounts.clone(), Arc::clone(&agents))
            .with_limit(limit)
            .with_key(key.clone());
        let connectors = ConnectorsApiState::with_tokens(Arc::clone(&api_tokens))
            .with_pg(pg.clone())
            .with_audit(audit.clone())
            .with_docker_hosts(collector.clone(), key.clone())
            .with_connections(connections.clone());
        let realtime = RealtimeApiState::new(
            Arc::clone(&api_tokens),
            Arc::clone(&agents),
            Arc::clone(&terminals),
        )
        .with_audit(audit.clone())
        .with_devices(devices.clone());
        let remote_view =
            RemoteViewState::new(Arc::clone(&api_tokens), Arc::clone(&agents), audit.clone());
        let ops_control = OpsControlState::new(
            Arc::clone(&api_tokens),
            Arc::new(RwLock::new(PowerController::default())),
            Arc::new(RwLock::new(RuntimeSettingsStore::default())),
            Arc::new(RwLock::new(UpdatePlanner::default())),
            Arc::clone(&groups),
            Arc::clone(&agents),
        )
        .with_pg(pg.clone())
        .with_devices_and_audit(devices.clone(), audit.clone())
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
        .with_devices(devices.clone());
        let ws = WsApiState::new(
            Arc::clone(&api_tokens),
            Arc::clone(&agent_tokens),
            Arc::clone(&agents),
            terminals,
            events.clone(),
            Arc::clone(&store),
        )
        .with_access_and_engine(access.clone(), Arc::clone(&engine));
        let mcp = McpState::new(Arc::clone(&store), api_token)
            .with_tokens(Arc::clone(&api_tokens))
            .with_audit(audit.clone());
        let parity = ParityApiState::new(
            Arc::clone(&api_tokens),
            Arc::clone(&store),
            agents,
            connectors.clone(),
            v2_compat.clone(),
            tls_enabled,
            strict_pq,
        )
        .with_audit(audit.clone());
        let notifications = Notifications::new(NotificationParts {
            pg: pg.clone(),
            key: key.clone(),
            audit: audit.clone(),
            store: Arc::clone(&store),
            suppression: AlertSuppression::new(Arc::clone(&groups), Arc::clone(&alerting)),
            groups: Arc::clone(&groups),
            accounts: accounts.clone(),
            hold: restore_hold.clone(),
            relay: parity.push_relay().cloned(),
        });
        let parity = parity.with_notifications(notifications.clone());
        let agent_updates = AgentUpdateState::new(UpdateParts {
            api_tokens: Arc::clone(&api_tokens),
            access: access.clone(),
            devices: devices.clone(),
            engine: Arc::clone(&engine),
            audit: audit.clone(),
            fleet: fleet.clone(),
            ops: ops_control.clone(),
        });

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
            key,
            restore_hold,
            applied_migrations: Arc::new(applied_migrations),
        }
    }

    /// Hydrates all sub-routers and shared domain managers from PostgreSQL on startup.
    pub async fn hydrate_from_postgres(&self) -> Result<PgDomainSummary, String> {
        let Some(pg) = &self.pg else {
            return Ok(PgDomainSummary::default());
        };
        self.audit.hydrate_from_pg().await?;
        self.edges.hydrate_from_pg().await?;
        self.fleet.hydrate_from_pg().await?;
        self.admin.hydrate_from_pg().await?;
        self.auth.hydrate_from_pg().await?;
        self.connectors.hydrate_from_pg().await?;
        self.connections.hydrate_from_pg().await?;
        self.ops_control.hydrate_from_pg().await?;
        self.v2_compat.hydrate_from_pg().await?;
        self.notifications.hydrate_from_pg().await?;
        pg.load_domain_summary().await
    }

    pub fn api_tokens(&self) -> &Arc<TokenRegistry> {
        &self.api_tokens
    }

    pub fn agent_tokens(&self) -> &Arc<TokenRegistry> {
        &self.agent_tokens
    }

    pub fn engine(&self) -> &Arc<HubEngine> {
        &self.engine
    }

    pub fn store(&self) -> &Arc<dyn HubStore> {
        &self.store
    }

    pub fn pg_repos(&self) -> Option<&Arc<PgHubRepos>> {
        self.pg.as_ref()
    }

    pub fn alerting(&self) -> &Arc<RwLock<AlertingEngine>> {
        &self.alerting
    }

    pub fn groups(&self) -> &Arc<RwLock<GroupManager>> {
        &self.groups
    }

    pub fn schedules(&self) -> &Arc<AsyncRwLock<ScheduleManager>> {
        &self.schedules
    }

    pub fn jobs(&self) -> &Arc<AsyncRwLock<JobQueue>> {
        &self.jobs
    }

    pub fn telemetry(&self) -> &Arc<RwLock<TelemetryStore>> {
        &self.telemetry
    }

    pub fn synthetics(&self) -> &Arc<RwLock<SyntheticRegistry>> {
        &self.synthetics
    }

    pub fn collector(&self) -> &CollectorSupervisor {
        &self.collector
    }

    pub fn fleet(&self) -> &FleetApiState {
        &self.fleet
    }

    pub fn admin(&self) -> &AdminApiState {
        &self.admin
    }

    pub fn auth(&self) -> &AuthApiState {
        &self.auth
    }

    pub fn connectors(&self) -> &ConnectorsApiState {
        &self.connectors
    }

    pub fn connections(&self) -> &Connections {
        &self.connections
    }

    pub fn realtime(&self) -> &RealtimeApiState {
        &self.realtime
    }

    pub fn remote_view(&self) -> &RemoteViewState {
        &self.remote_view
    }

    pub fn ops_control(&self) -> &OpsControlState {
        &self.ops_control
    }

    pub fn files(&self) -> &FilesApiState {
        &self.files
    }

    pub fn stacks(&self) -> &StacksApiState {
        &self.stacks
    }

    pub fn v2_compat(&self) -> &V2CompatState {
        &self.v2_compat
    }

    pub fn ws(&self) -> &WsApiState {
        &self.ws
    }

    pub fn mcp(&self) -> &McpState {
        &self.mcp
    }

    pub fn parity(&self) -> &ParityApiState {
        &self.parity
    }

    pub fn notifications(&self) -> &Notifications {
        &self.notifications
    }

    pub fn agent_updates(&self) -> &AgentUpdateState {
        &self.agent_updates
    }

    pub fn events(&self) -> &RealtimeEventBus {
        &self.events
    }

    pub fn access(&self) -> &AgentAccess {
        &self.access
    }

    pub fn accounts(&self) -> &Accounts {
        &self.accounts
    }

    pub(crate) fn audit(&self) -> &AuditLog {
        &self.audit
    }

    pub(crate) fn devices(&self) -> &Devices {
        &self.devices
    }

    /// The key that encrypts saved credentials. Set it before the Hub loads its database.
    pub fn key(&self) -> &KeySlot {
        &self.key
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
        let webhooks = pg.automation.list_webhooks().await;
        let webhooks = webhooks.map_err(|err| err.to_string())?;
        Ok(webhooks
            .iter()
            .any(|w| is_sealed_text(&w.secret_ciphertext)))
    }

    pub fn restore_hold(&self) -> &RestoreHold {
        &self.restore_hold
    }

    pub fn applied_migrations(&self) -> &BTreeMap<u32, String> {
        &self.applied_migrations
    }

    /// Revokes an agent bearer token across both HTTP heartbeats and `/api/v2/agents/ws`.
    pub fn revoke_agent_token(&self, token: &str) {
        self.agent_tokens.revoke(token);
    }
}
