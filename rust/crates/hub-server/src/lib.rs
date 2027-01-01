//! Axum HTTP API server and in-process loopback harness for the LabTether Rust hub.

pub mod access;
pub mod accounts;
pub mod acme;
pub mod agent_access;
pub mod agent_updates;
mod app_state;
pub mod audit_log;
mod browser;
pub mod connections;
pub mod consoles;
pub mod daemons;
pub mod data_key;
pub mod demo;
mod device_logs;
mod device_removal;
pub mod device_token;
pub mod devices;
mod edits;
pub mod healthcheck;
pub mod http_util;
pub mod import_v2;
pub mod incidents;
pub mod ipmi;
pub mod mcp;
mod metric_history;
mod not_modified;
pub mod notifications;
pub mod pg_backing;
pub mod recordings;
pub mod remote_view;
mod restore_hold;
pub mod routes_admin;
pub mod routes_auth;
pub mod routes_connectors;
mod routes_core;
pub mod routes_files;
pub mod routes_fleet;
mod routes_metrics;
pub mod routes_ops_control;
pub mod routes_parity;
pub mod routes_realtime;
pub mod routes_stacks;
pub mod routes_v2_compat;
pub mod routes_ws;
pub mod sign_in_limit;
mod startup;
pub mod tailscale;
mod test_hub;
pub mod tls;
pub mod topology_edges;
pub mod ws_broker;

use std::collections::BTreeMap;

use axum::Router;
use axum::routing::{delete, get, post};
use labtether_hub_db::{MIGRATIONS, MigrationError, plan_migrations};

use access::AccessGate;
pub use agent_updates::{AgentUpdateState, agent_updates_router};
pub use app_state::AppState;
pub use browser::{WebApp, WebFile, known_as};
pub use connections::{Connections, connections_router};
pub use consoles::{Consoles, consoles_router};
pub use healthcheck::{
    HealthcheckConfig, HealthcheckReport, parse_healthcheck_args, run_healthcheck,
};
pub use mcp::{McpState, mcp_router};
pub use pg_backing::{PgDomainSummary, PgHubRepos};
pub use remote_view::{RemoteViewState, remote_view_router};
pub use restore_hold::RestoreHold;
pub use routes_admin::{AdminApiState, admin_router};
pub use routes_auth::{AuthApiState, auth_router};
pub use routes_connectors::{ConnectorsApiState, connectors_router};
pub use routes_files::{FilesApiState, files_router};
pub use routes_fleet::{FleetApiState, fleet_router};
pub use routes_ops_control::{OpsControlState, ops_control_router};
pub use routes_parity::{ParityApiState, parity_router};
pub use routes_realtime::{RealtimeApiState, realtime_router};
pub use routes_stacks::{StacksApiState, stacks_router};
pub use routes_v2_compat::{SecurityPostureResponse, V2CompatState, v2_compat_router};
pub use routes_ws::{WsApiState, ws_router};
pub use sign_in_limit::TrustedProxies;
pub use startup::OwnerSetup;
pub use tailscale::{TailscaleConfig, TailscaleManager, tailscale_router};
pub use test_hub::TestHub;
pub use tls::{
    TlsServeLimits, serve_pq_tls, serve_pq_tls_with_limits, serve_pq_tls_with_resolver,
    serve_pq_tls_with_resolver_and_limits,
};

/// The LabTether release this Hub belongs to: the release build's tag, else the workspace
/// version, which `tests::version_is_the_release_version` keeps equal to the `VERSION` file.
pub const VERSION: &str = match option_env!("LABTETHER_HUB_VERSION") {
    Some(tag) => without_leading_v(tag),
    None => env!("CARGO_PKG_VERSION"),
};

const fn without_leading_v(tag: &str) -> &str {
    match tag.as_bytes() {
        [b'v', ..] => tag.split_at(1).1,
        _ => tag,
    }
}

/// Plans and records built-in schema migrations during Hub startup.
pub fn apply_builtin_migrations() -> Result<BTreeMap<u32, String>, MigrationError> {
    let mut applied = BTreeMap::new();
    for migration in plan_migrations(MIGRATIONS, &applied)? {
        applied.insert(migration.version, migration.checksum_hex());
    }
    Ok(applied)
}

pub fn router(state: AppState) -> Router {
    let fleet = state.fleet().clone();
    let admin = state.admin().clone();
    let auth = state.auth().clone();
    let connectors = state.connectors().clone();
    let connections = state.connections().clone();
    let consoles = state.consoles().clone();
    let tailscale = state.tailscale().clone();
    let realtime = state.realtime().clone();
    let remote_view = state.remote_view().clone();
    let ops_control = state.ops_control().clone();
    let files = state.files().clone();
    let stacks = state.stacks().clone();
    let v2_compat = state.v2_compat().clone();
    let ws = state.ws().clone();
    let mcp = state.mcp().clone();
    let parity = state.parity().clone();
    let notifications = state.notifications().clone();
    let api_tokens = state.api_tokens().clone();
    let agent_updates = state.agent_updates().clone();
    let incidents = state.incidents().clone();
    let recordings = state.recordings().clone();
    let trusted_proxies = state.trusted_proxies().clone();
    let demo_mode = state.is_demo_mode();
    let demo_routes = demo::demo_router(state.clone());
    let gate = AccessGate::new(
        state.api_tokens().clone(),
        state.auth().auth().clone(),
        state.pg_repos().cloned(),
        state.restore_hold().clone(),
        demo_mode,
    );
    let routes = Router::new()
        .route("/", get(routes_core::identity))
        .route("/healthz", get(routes_core::healthz))
        .route("/metrics", get(routes_metrics::prometheus_metrics))
        .route("/api/v2/nodes", get(routes_core::list_nodes))
        .route("/api/v2/assets/{id}", delete(device_removal::remove_device))
        .route(
            "/api/v2/assets/{id}/metrics",
            get(metric_history::device_metrics),
        )
        .route("/api/v2/alerts", get(routes_core::list_alerts))
        .route(
            "/api/v2/alerts/{asset_id}/ack",
            post(routes_core::ack_alert),
        )
        .route(
            "/api/v2/agents/heartbeat",
            post(routes_core::post_heartbeat),
        )
        .with_state(state)
        .merge(demo_routes)
        .merge(fleet_router(fleet))
        .merge(admin_router(admin))
        .merge(auth_router(auth))
        .merge(connectors_router(connectors))
        .merge(connections_router(connections))
        .merge(consoles_router(consoles))
        .merge(tailscale_router(tailscale))
        .merge(realtime_router(realtime))
        .merge(remote_view_router(remote_view))
        .merge(ops_control_router(ops_control))
        .merge(files_router(files))
        .merge(stacks_router(stacks))
        .merge(v2_compat_router(v2_compat))
        .merge(ws_router(ws))
        .merge(mcp_router(mcp))
        .merge(parity_router(parity))
        .merge(notifications::router(notifications, api_tokens))
        .merge(agent_updates_router(agent_updates))
        .merge(incidents::router(incidents))
        .merge(recordings::router(recordings))
        .layer(axum::middleware::from_fn(not_modified::answer));
    let protected = gate.protect(routes);
    let guarded = if demo_mode {
        demo::enforce_read_only(protected)
    } else {
        protected
    };
    browser::with_cookie_sessions(guarded).layer(axum::Extension(trusted_proxies))
}

#[cfg(test)]
mod tests {
    /// Risk: the Hub reports 0.1.0 while the release is 3.x, so clients take it for another Hub.
    #[test]
    fn version_is_the_release_version() {
        assert_eq!(super::without_leading_v("v3.0.0-alpha.1"), "3.0.0-alpha.1");
        if option_env!("LABTETHER_HUB_VERSION").is_none() {
            let release = include_str!("../../../../VERSION").trim();
            assert_eq!(super::VERSION, release);
        }
    }
}
