//! What the page starts and what each heartbeat lists, as Go's `run.go`
//! and `connector_discovery.go`.

use labtether_agent_config::{Environment, HostFacts, Settings, load};
use labtether_agent_core::Features;
use labtether_agent_security::CommandPolicy;

use super::engine::{Reply, StandIn};
use crate::Commands;
use crate::docker::{CONNECTOR, DISCOVERY, EVENTS, STATS, metadata_endpoint, register};

fn settings_and_commands(pairs: &[(&str, &str)]) -> (Settings, Commands) {
    let dir = std::env::temp_dir().join("lt-docker-unused");
    let path = |name: &str| dir.join(name).display().to_string();
    let mut all = vec![
        ("LABTETHER_TOKEN_FILE".to_owned(), path("agent-token")),
        (
            "LABTETHER_AGENT_SETTINGS_FILE".to_owned(),
            path("agent-config.json"),
        ),
    ];
    all.extend(
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned())),
    );
    let host = HostFacts {
        hostname: "nas01".into(),
        version: "0.1.0".into(),
    };
    let env = Environment::from_pairs(all);
    let settings = load(&env, &host).unwrap().settings;
    let commands = Commands::new(CommandPolicy::new(&settings.command_security, &env));
    (settings, commands)
}

/// The producers, the heartbeat's connectors as `(endpoint, reachable)`,
/// the handlers and the advertisement of a build with only this page.
fn built(pairs: &[(&str, &str)]) -> (Vec<&'static str>, Vec<(String, bool)>, Features) {
    let mut features = Features::new();
    let (settings, commands) = settings_and_commands(pairs);
    register(&mut features, &settings, &commands);
    let connectors = features
        .connector_sources()
        .iter()
        .flat_map(|list| list())
        .map(|info| {
            assert_eq!(info.r#type, "docker");
            (info.endpoint, info.reachable)
        })
        .collect();
    (features.producer_names(), connectors, features)
}

// Faults: the heartbeat leaves out an endpoint that answers (the Hub never
// sets up its Docker collector, so the Containers page stays empty), lists
// one that does not in `auto` mode, or leaves it out in `true` mode; the
// collector starts on an endpoint that did not answer at start, or not on
// one that did; Docker runs when turned off; a live Docker host fails to
// advertise `cap_docker=manage` and all 10 handlers, or an unreachable/disabled
// Docker host advertises `cap_docker=manage`.
#[test]
fn starts_and_lists_what_go_does() {
    let answering = StandIn::start("ping", vec![("/_ping".into(), Reply::ok("OK"))]);
    let live = answering.socket.display().to_string();
    let collector = vec![CONNECTOR, DISCOVERY, STATS, EVENTS];
    let missing = "/nonexistent/docker.sock";

    let (producers, connectors, features) = built(&[("LABTETHER_DOCKER_SOCKET", &live)]);
    assert_eq!(producers, collector);
    assert_eq!(connectors, [(format!("unix://{live}"), true)]);
    let mut handled = features.message_types();
    handled.sort_unstable();
    assert_eq!(
        handled,
        vec![
            "docker.action",
            "docker.compose.action",
            "docker.compose.action.v2",
            "docker.endpoint.test",
            "docker.exec.close",
            "docker.exec.input",
            "docker.exec.resize",
            "docker.exec.start",
            "docker.logs.start",
            "docker.logs.stop",
        ]
    );
    let metadata = features.advertised().metadata;
    assert_eq!(
        metadata.get("cap_docker").map(String::as_str),
        Some("manage")
    );

    let unix_form = format!("unix://{live}");
    let (producers, connectors, _) = built(&[
        ("LABTETHER_DOCKER_SOCKET", &unix_form),
        ("LABTETHER_DOCKER_ENABLED", "TRUE"),
    ]);
    assert_eq!(
        (producers, connectors),
        (collector.clone(), vec![(unix_form.clone(), true)])
    );

    let (producers, connectors, features) = built(&[("LABTETHER_DOCKER_SOCKET", missing)]);
    assert_eq!((producers, connectors), (vec![CONNECTOR], vec![]));
    assert!(features.message_types().is_empty());

    let (producers, connectors, features) = built(&[
        ("LABTETHER_DOCKER_SOCKET", missing),
        ("LABTETHER_DOCKER_ENABLED", "true"),
    ]);
    assert_eq!(
        (producers, connectors),
        (vec![CONNECTOR], vec![(format!("unix://{missing}"), false)])
    );
    assert!(features.message_types().is_empty());

    let tcp = "http://192.0.2.10:2375";
    let (producers, connectors, features) = built(&[
        ("LABTETHER_DOCKER_SOCKET", tcp),
        ("LABTETHER_DOCKER_ENABLED", "true"),
    ]);
    assert_eq!(
        (producers, connectors),
        (vec![CONNECTOR], vec![(tcp.to_owned(), false)])
    );
    assert!(features.message_types().is_empty());

    let (producers, connectors, features) = built(&[
        ("LABTETHER_DOCKER_SOCKET", &live),
        ("LABTETHER_DOCKER_ENABLED", "false"),
    ]);
    assert!(producers.is_empty() && connectors.is_empty() && features.message_types().is_empty());
}

// Fault: the endpoint reaches the Hub in another form than Go's
// (`unix://` before an absolute path), so the Hub sees a different
// endpoint for the same Docker.
#[test]
fn endpoints_are_listed_in_go_form() {
    assert_eq!(
        metadata_endpoint("/var/run/docker.sock"),
        "unix:///var/run/docker.sock"
    );
    assert_eq!(
        metadata_endpoint("unix:///run/user/1000/docker.sock"),
        "unix:///run/user/1000/docker.sock"
    );
    assert_eq!(
        metadata_endpoint(" http://192.0.2.10:2375 "),
        "http://192.0.2.10:2375"
    );
}
