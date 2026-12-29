//! The standalone macOS Developer ID agent advertises full v3 device
//! capabilities (disks, network, native processes, launchd services, Homebrew
//! packages, power actions, scoped files, PTY terminals, and Docker Compose
//! stacks) with no `agent_edition=monitoring` restriction.

use labtether_agent_capabilities::{Commands, all, hub_commands, hub_files, hub_terminals};
use labtether_agent_config::{Environment, HostFacts, load};
use labtether_agent_security::CommandPolicy;

/// Risk: macOS falls back to the retired Mac App Store monitoring edition or
/// omits core v3 capabilities (`processes`, `process.stop`, `services`,
/// `power`, `files`, `terminal`).
#[test]
fn macos_registers_full_agent_capabilities() {
    let dir = std::env::temp_dir().join("lt-capabilities-macos");
    let path = |name: &str| dir.join(name).display().to_string();
    let env = Environment::from_pairs([
        ("LABTETHER_TOKEN_FILE", path("agent-token")),
        ("LABTETHER_AGENT_SETTINGS_FILE", path("agent-config.json")),
        ("LABTETHER_DOCKER_ENABLED", "false".to_owned()),
        ("PATH", "/bin:/usr/bin:/sbin:/usr/sbin".to_owned()),
    ]);
    let host = HostFacts {
        hostname: "mac01".into(),
        version: "3.0.0".into(),
    };
    let settings = load(&env, &host).unwrap().settings;
    let commands = Commands::new(CommandPolicy::new(&settings.command_security, &env));

    let features = all(&settings, &commands);
    let advertised = features.advertised();
    assert!(
        !advertised.metadata.contains_key("agent_edition"),
        "retired monitoring edition must not be advertised: {:?}",
        advertised.metadata
    );
    assert_eq!(
        advertised
            .metadata
            .get("service_backend")
            .map(String::as_str),
        Some("launchd")
    );
    assert_eq!(
        advertised.metadata.get("cap_processes").map(String::as_str),
        Some("list,kill")
    );
    assert_eq!(
        advertised.metadata.get("cap_services").map(String::as_str),
        Some("list,action")
    );
    for cap in ["files", "power", "terminal"] {
        assert!(
            advertised.capabilities.iter().any(|c| c == cap),
            "missing capability {cap} in {:?}",
            advertised.capabilities
        );
    }

    let v3 = hub_commands(&settings, &commands);
    for kind in [
        "disk.list",
        "network.list",
        "process.list",
        "process.kill",
        "service.list",
        "service.action",
        "power.action",
    ] {
        assert!(v3.handles(kind), "hub_commands missing {kind}");
    }
    assert!(hub_files(&settings).is_some());
    assert!(hub_terminals(&commands).is_some());
}
