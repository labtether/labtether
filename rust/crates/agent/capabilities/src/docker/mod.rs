//! Docker on Linux: inventory, deltas, container stats, engine events,
//! container lifecycle actions, Compose v1/v2 actions + deploy, interactive
//! endpoint testing, live container log streaming, and hijacked container exec
//! over Unix sockets or outbound-policy-validated HTTP(S)/TLS endpoints.
//!
//! Ported from Go's `internal/agentcore/docker` and
//! `internal/agentcore/docker_endpoint_test_handler.go`.

mod actions;
mod compose;
mod compose_actions;
mod compose_deploy;
mod compose_memory;
mod compose_tls;
mod discovery;
mod endpoint_test;
pub(crate) mod engine;
mod engine_ops;
mod events;
mod exec;
mod inventory;
mod log_decode;
mod logs;
pub(crate) mod raw;
pub(crate) mod schedule;
pub(crate) mod stacks;
mod stats;
pub(crate) mod transport;
mod transport_stream;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use labtether_agent_config::{DockerMode, Settings};
use labtether_agent_core::{Features, HubSender, Stop};
use labtether_agent_security::outbound::Outbound;
use labtether_protocol::{
    ConnectorInfo, DockerActionData, DockerComposeActionData, MSG_DOCKER_ACTION,
    MSG_DOCKER_ACTION_RESULT, MSG_DOCKER_COMPOSE_ACTION, MSG_DOCKER_COMPOSE_ACTION_V2,
    MSG_DOCKER_COMPOSE_RESULT, MSG_DOCKER_ENDPOINT_TEST, MSG_DOCKER_EXEC_CLOSE,
    MSG_DOCKER_EXEC_INPUT, MSG_DOCKER_EXEC_RESIZE, MSG_DOCKER_EXEC_START, MSG_DOCKER_LOGS_START,
    MSG_DOCKER_LOGS_STOP,
};

use crate::Commands;
use compose_actions::{compose_wire_contract, handle_compose_action};
use compose_memory::ComposeMemory;
use discovery::Inventory;
use endpoint_test::EndpointTester;
use engine::Blocking;
use exec::DockerExecManager;
use logs::DockerLogManager;
use schedule::{DISCOVERY_QUEUE, STATS_QUEUE, Trigger, Triggers, queue_discovery};
use transport::EngineEndpoint;

/// The producers' names.
pub const DISCOVERY: &str = "docker-discovery";
pub const STATS: &str = "docker-stats";
pub const EVENTS: &str = "docker-events";
pub const CONNECTOR: &str = "docker-connector";

/// Go's `IsAvailable` limit at start, and `dockerEndpointReachable`'s
/// limit and cache age for the heartbeat.
const START_CHECK: Duration = Duration::from_secs(5);
const CONNECTOR_CHECK: Duration = Duration::from_secs(4);
const CONNECTOR_AGE: Duration = Duration::from_secs(60);

/// Go's `connectorDockerEndpointForMetadata`.
fn metadata_endpoint(endpoint: &str) -> String {
    let trimmed = endpoint.trim();
    if trimmed.starts_with('/') {
        format!("unix://{trimmed}")
    } else {
        trimmed.to_owned()
    }
}

/// The heartbeat's Docker entry and its last check.
struct Connector {
    mode: DockerMode,
    endpoint_label: String,
    target: Option<EngineEndpoint>,
    reachable: AtomicBool,
}

impl Connector {
    fn check(&self, limit: Duration) -> bool {
        let reachable = self
            .target
            .as_ref()
            .is_some_and(|target| target.exists_if_unix() && engine::ping(target, limit));
        self.reachable.store(reachable, Ordering::Relaxed);
        reachable
    }

    fn list(&self) -> Vec<ConnectorInfo> {
        let reachable = self.reachable.load(Ordering::Relaxed);
        if !reachable && self.mode != DockerMode::On {
            return Vec::new();
        }
        vec![ConnectorInfo {
            r#type: "docker".to_owned(),
            endpoint: self.endpoint_label.clone(),
            reachable,
        }]
    }
}

/// The state shared by the collector threads and Docker request handlers.
struct Collector {
    endpoint: EngineEndpoint,
    interval: Duration,
    inventory: Inventory,
    discovery: Triggers<Trigger>,
    stats: Triggers<()>,
}

impl Collector {
    fn engine(&self, stop: &Stop, name: &str) -> Option<Blocking> {
        Blocking::new(self.endpoint.clone(), stop)
            .map_err(|error| log::error!("{name}: could not start: {error}"))
            .ok()
    }

    fn refresh_soon(&self) {
        queue_discovery(
            &self.discovery,
            Trigger {
                full: true,
                immediate: true,
            },
        );
        self.stats.push(());
    }
}

/// Registers the Docker page (producers, heartbeat connector, and all 10
/// `cap_docker=manage` handlers when Docker is available at start). Returns
/// the active endpoint when the collector runs, for the web service page.
pub fn register(
    features: &mut Features,
    settings: &Settings,
    commands: &Commands,
) -> Option<EngineEndpoint> {
    let docker = &settings.docker;
    let name = &settings.name;
    if docker.mode == DockerMode::Off {
        log::info!("{name}: Docker collector disabled by configuration");
        return None;
    }

    let outbound = Outbound::new(&settings.web_services.proxy.outbound);
    let target = match EngineEndpoint::parse(&docker.endpoint, &outbound) {
        Ok(ep) => Some(ep),
        Err(err) => {
            log::info!(
                "{name}: Docker endpoint {} could not be configured: {err}",
                docker.endpoint
            );
            None
        }
    };

    let connector = Arc::new(Connector {
        mode: docker.mode,
        endpoint_label: metadata_endpoint(&docker.endpoint),
        target: target.clone(),
        reachable: AtomicBool::new(false),
    });

    let available = std::thread::scope(|scope| {
        scope
            .spawn(|| connector.check(START_CHECK))
            .join()
            .unwrap_or(false)
    });
    let listed = Arc::clone(&connector);
    features.heartbeat_connectors(move || listed.list());
    features.on_start(CONNECTOR, move |_sender: &dyn HubSender, stop: &Stop| {
        while !stop.wait(CONNECTOR_AGE) {
            connector.check(CONNECTOR_CHECK);
        }
    });

    let endpoint = match (available, target) {
        (true, Some(endpoint)) => endpoint,
        _ if docker.mode == DockerMode::On => {
            log::info!(
                "{name}: Docker collector explicitly enabled but endpoint unavailable: {}",
                docker.endpoint
            );
            return None;
        }
        _ => {
            log::info!(
                "{name}: Docker endpoint not available at {}, Docker collector disabled",
                docker.endpoint
            );
            return None;
        }
    };

    let mode = if docker.mode == DockerMode::On {
        "true"
    } else {
        "auto"
    };
    log::info!(
        "{name}: Docker collector enabled ({mode}): {}",
        docker.endpoint
    );
    start_collector_and_handlers(features, settings, commands, outbound, endpoint.clone());
    Some(endpoint)
}

fn start_collector_and_handlers(
    features: &mut Features,
    settings: &Settings,
    commands: &Commands,
    outbound: Outbound,
    endpoint: EngineEndpoint,
) {
    let contract = compose_wire_contract(&endpoint);
    let collector = Arc::new(Collector {
        endpoint: endpoint.clone(),
        interval: settings.docker.discovery_interval,
        inventory: Inventory::with_compose_contract(
            ComposeMemory::load(Some(settings.state_dir())),
            contract,
        ),
        discovery: Triggers::new(DISCOVERY_QUEUE),
        stats: Triggers::new(STATS_QUEUE),
    });

    // Producers: discovery, stats, events.
    let shared = Arc::clone(&collector);
    features.on_start(DISCOVERY, move |sender: &dyn HubSender, stop: &Stop| {
        let Some(engine) = shared.engine(stop, DISCOVERY) else {
            return;
        };
        let waker = Arc::clone(&shared);
        let _wake = stop.on_stop(move || waker.discovery.wake());
        schedule::run_discovery(
            &shared.inventory,
            &engine,
            sender,
            stop,
            &shared.discovery,
            shared.interval,
        );
    });
    let shared = Arc::clone(&collector);
    features.on_start(STATS, move |sender: &dyn HubSender, stop: &Stop| {
        let Some(engine) = shared.engine(stop, STATS) else {
            return;
        };
        let waker = Arc::clone(&shared);
        let _wake = stop.on_stop(move || waker.stats.wake());
        schedule::run_stats(
            &shared.inventory,
            &engine,
            sender,
            stop,
            &shared.stats,
            shared.interval,
        );
    });
    let events_collector = Arc::clone(&collector);
    features.on_start(EVENTS, move |sender: &dyn HubSender, stop: &Stop| {
        let Some(engine) = events_collector.engine(stop, EVENTS) else {
            return;
        };
        events::run(
            &engine,
            sender,
            stop,
            &events_collector.discovery,
            &events_collector.stats,
        );
    });

    // All 10 `cap_docker=manage` request handlers.
    register_handlers(features, commands, outbound, collector, endpoint);
}

fn register_handlers(
    features: &mut Features,
    commands: &Commands,
    outbound: Outbound,
    collector: Arc<Collector>,
    endpoint: EngineEndpoint,
) {
    // 1. docker.action
    let act_collector = Arc::clone(&collector);
    features.on_request(
        MSG_DOCKER_ACTION,
        MSG_DOCKER_ACTION_RESULT,
        |req: &DockerActionData| &req.request_id,
        move |req| {
            actions::handle_docker_action(&act_collector.endpoint, req, || {
                act_collector.refresh_soon();
            })
        },
    );

    // 2 & 3. docker.compose.action and docker.compose.action.v2
    for kind in [MSG_DOCKER_COMPOSE_ACTION, MSG_DOCKER_COMPOSE_ACTION_V2] {
        let compose_collector = Arc::clone(&collector);
        let policy = Arc::clone(&commands.policy);
        features.on_request(
            kind,
            MSG_DOCKER_COMPOSE_RESULT,
            |req: &DockerComposeActionData| &req.request_id,
            move |req| {
                handle_compose_action(
                    kind,
                    req,
                    &compose_collector.endpoint,
                    &compose_collector.inventory,
                    &policy,
                    None,
                    || compose_collector.refresh_soon(),
                )
            },
        );
    }

    // 4. docker.endpoint.test
    let tester = EndpointTester::new(outbound);
    features.on_message_with_context(MSG_DOCKER_ENDPOINT_TEST, move |msg, ctx| {
        tester.handle(msg, ctx)
    });

    // 5 & 6. docker.logs.start / docker.logs.stop
    let log_mgr = DockerLogManager::new(endpoint.clone());
    let log_start = log_mgr.clone();
    features.on_stream_message(MSG_DOCKER_LOGS_START, move |msg, _ctx, sink| {
        log_start.handle_start(msg, sink);
    });
    let log_stop = log_mgr.clone();
    features.on_message(MSG_DOCKER_LOGS_STOP, move |msg| {
        log_stop.handle_stop(msg);
        None
    });

    // 7..10. docker.exec.{start,input,resize,close}
    let exec_mgr = DockerExecManager::new(endpoint);
    let exec_start = exec_mgr.clone();
    features.on_stream_message(MSG_DOCKER_EXEC_START, move |msg, _ctx, sink| {
        exec_start.handle_start(msg, sink);
    });
    let exec_input = exec_mgr.clone();
    features.on_message(MSG_DOCKER_EXEC_INPUT, move |msg| {
        exec_input.handle_input(msg);
        None
    });
    let exec_resize = exec_mgr.clone();
    features.on_message(MSG_DOCKER_EXEC_RESIZE, move |msg| {
        exec_resize.handle_resize(msg);
        None
    });
    let exec_close = exec_mgr.clone();
    features.on_message(MSG_DOCKER_EXEC_CLOSE, move |msg| {
        exec_close.handle_close(msg);
        None
    });

    features.on_disconnect(move || {
        log_mgr.close_all();
        exec_mgr.close_all();
    });
}

/// Probes a Docker endpoint string (`settings test docker [endpoint]`) using
/// the configured outbound network policy and a 5-second timeout.
pub fn test_endpoint(
    endpoint: &str,
    outbound: &labtether_agent_config::OutboundSettings,
) -> Result<(), String> {
    let policy = Outbound::new(outbound);
    engine::check_endpoint(endpoint, &policy, Duration::from_secs(5))
        .map_err(|_| format!("docker endpoint unreachable: {endpoint}"))
}

#[cfg(test)]
mod tests;
