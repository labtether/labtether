//! The parts of the Hub, for its routes, its background work and the tests.

use super::*;

impl AppState {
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

    /// Constructs Hub state backed by a migrated [`SqliteStore`] and shared [`PgHubRepos`].
    pub fn with_sqlite(
        sqlite_store: Arc<SqliteStore>,
        api_token: &str,
        agent_token: &str,
        tls_enabled: bool,
        strict_pq: bool,
    ) -> Self {
        let repos = Arc::new(PgHubRepos::from_sqlite(&sqlite_store));
        let store: Arc<dyn HubStore> = sqlite_store;
        Self::build(
            store,
            Some(repos),
            api_token,
            agent_token,
            tls_enabled,
            strict_pq,
        )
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

    pub fn consoles(&self) -> &Consoles {
        &self.consoles
    }

    pub fn tailscale(&self) -> &TailscaleManager {
        &self.tailscale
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

    /// Every incident, and the news about them.
    pub fn incidents(&self) -> &Incidents {
        &self.incidents
    }

    /// Recordings of terminals and remote screens.
    pub fn recordings(&self) -> &Recordings {
        &self.recordings
    }

    /// The key that encrypts saved credentials and recordings. Set it before the Hub loads its database.
    pub fn key(&self) -> &KeySlot {
        &self.key
    }

    /// Unix timestamp when this Hub state started.
    pub(crate) fn started_unix(&self) -> i64 {
        self.started_unix
    }

    /// Builds a [`PgDomainSummary`] from already-hydrated in-memory managers without
    /// running redundant full-table queries at startup.
    pub(super) fn hydrated_domain_summary(&self) -> PgDomainSummary {
        let users = self
            .accounts
            .service()
            .list_users()
            .map(|u| u.len())
            .unwrap_or(0);
        let groups = self
            .groups
            .read()
            .map(|g| g.list_groups().len())
            .unwrap_or(0);
        let topology_edges = self.edges.list().len();
        let (alert_rules, open_incidents) = self
            .alerting
            .read()
            .map(|a| {
                (
                    a.list_rules().len(),
                    a.list_incidents(Some(labtether_hub_core::alerting::IncidentState::Open))
                        .len(),
                )
            })
            .unwrap_or((0, 0));
        PgDomainSummary {
            users,
            groups,
            topology_edges,
            alert_rules,
            open_incidents,
            ..PgDomainSummary::default()
        }
    }
}
