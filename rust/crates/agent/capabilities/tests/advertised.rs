//! The heartbeat's words must be the Hub's words for exactly the requests
//! this agent answers, in the Linux and the macOS build. The agent says
//! `agent_capability_mode=explicit`, so the Hub sends it only what it
//! advertises and refuses everything else with 422 `agent_unsupported`
//! (the Hub's `internal/agentcaps/agentcaps.go`). A handled request without
//! its word is a page the Hub never offers; a word without a handler is a
//! page the Hub offers that times out.

use std::collections::BTreeSet;

use labtether_agent_capabilities::{Commands, all};
use labtether_agent_config::{Environment, HostFacts, load};

/// The Hub's metadata rule, copied from `messageNeeds` in the Hub's
/// `internal/agentcaps/agentcaps.go`: `(request, key, token)`. Only rows for
/// pages built into this agent are listed so any unexpected word fails.
const HUB_WORDS: &[(&str, &str, &str)] = &[
    ("disk.list", "cap_disks", "list"),
    ("process.list", "cap_processes", "list"),
    ("process.kill", "cap_processes", "kill"),
    ("service.list", "cap_services", "list"),
    ("service.action", "cap_services", "action"),
    ("network.list", "cap_network", "list"),
    ("network.action", "cap_network", "action"),
    ("package.list", "cap_packages", "list"),
    ("package.action", "cap_packages", "action"),
    ("cron.list", "cap_schedules", "list"),
    ("users.list", "cap_users", "list"),
    ("journal.query", "cap_logs", "query"),
    ("webservice.sync", "cap_web_services", "sync"),
    ("wol.send", "cap_wol", "send"),
    ("ssh_key.install", "cap_ssh_keys", "manage"),
    ("ssh_key.remove", "cap_ssh_keys", "manage"),
    ("command.request", "cap_commands", "run"),
    ("docker.action", "cap_docker", "manage"),
    ("docker.compose.action", "cap_docker", "manage"),
    ("docker.compose.action.v2", "cap_docker", "manage"),
    ("docker.endpoint.test", "cap_docker", "manage"),
    ("docker.logs.start", "cap_docker", "manage"),
    ("docker.logs.stop", "cap_docker", "manage"),
    ("docker.exec.start", "cap_docker", "manage"),
    ("docker.exec.input", "cap_docker", "manage"),
    ("docker.exec.resize", "cap_docker", "manage"),
    ("docker.exec.close", "cap_docker", "manage"),
    ("agent.settings.apply", "cap_settings", "apply"),
];

/// The Hub's heartbeat `capabilities` list rules: `(request, capability)`.
const HUB_CAPABILITIES: &[(&str, &str)] = &[
    ("power.action", "power"),
    ("file.list", "files"),
    ("file.read", "files"),
    ("file.write", "files"),
    ("file.mkdir", "files"),
    ("file.delete", "files"),
    ("file.rename", "files"),
    ("file.copy", "files"),
    ("file.search", "files"),
    ("terminal.probe", "terminal"),
    ("terminal.start", "terminal"),
    ("terminal.data", "terminal"),
    ("terminal.resize", "terminal"),
    ("terminal.close", "terminal"),
    ("terminal.tmux.kill", "terminal"),
];

/// Advertised tokens that make the Hub send nothing: it reads the logs it
/// stores (`stored`) and takes the `log.batch` messages the agent sends on
/// its own (`stream`).
const NO_REQUEST: &[(&str, &str)] = &[("cap_logs", "stored"), ("cap_logs", "stream")];

/// Host keys and the values allowed for them: Go's names.
const BACKENDS: &[(&str, &[&str])] = &[
    ("log_backend", &["journalctl", "none"]),
    ("network_backend", &["ifconfig"]),
    ("network_action_backend", &["netplan", "nmcli", "none"]),
    ("power_actions", &["reboot,shutdown"]),
    ("service_backend", &["systemd", "scm", "none"]),
    ("terminal_reports_tmux_detach", &["true"]),
    (
        "package_backend",
        &[
            "apt-get",
            "dnf",
            "yum",
            "zypper",
            "pacman",
            "apk",
            "dpkg-query",
            "rpm",
            "none",
        ],
    ),
];

/// The features of an agent whose `PATH` is `search_path`.
fn features(search_path: &str) -> labtether_agent_core::Features {
    features_with(search_path, &[])
}

/// As [`features`], with more variables set.
fn features_with(search_path: &str, extra: &[(&str, &str)]) -> labtether_agent_core::Features {
    let dir = std::env::temp_dir().join("lt-capabilities-unused");
    let path = |name: &str| dir.join(name).display().to_string();
    let mut pairs = vec![
        ("LABTETHER_TOKEN_FILE".to_owned(), path("agent-token")),
        (
            "LABTETHER_AGENT_SETTINGS_FILE".to_owned(),
            path("agent-config.json"),
        ),
        ("PATH".to_owned(), search_path.to_owned()),
        // The Docker page probes the test host's engine; these tests are
        // about the words of the pages that answer requests.
        ("LABTETHER_DOCKER_ENABLED".to_owned(), "false".to_owned()),
    ];
    pairs.extend(
        extra
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned())),
    );
    let env = Environment::from_pairs(pairs);
    let host = HostFacts {
        hostname: "nas01".into(),
        version: "0.1.0".into(),
    };
    let settings = load(&env, &host).unwrap().settings;
    #[cfg(target_os = "linux")]
    let commands = Commands::new(labtether_agent_security::CommandPolicy::new(
        &settings.command_security,
        &env,
    ));
    #[cfg(target_os = "macos")]
    let commands = Commands::none();
    all(&settings, &commands)
}

/// A folder of empty executable files named `tools`, removed on drop.
struct Tools(std::path::PathBuf);

impl Tools {
    fn new(name: &str, tools: &[&str]) -> Self {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("lt-tools-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for tool in tools {
            let path = dir.join(tool);
            std::fs::write(&path, "#!/bin/sh\n").unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        Self(dir)
    }

    fn path(&self) -> String {
        self.0.display().to_string()
    }
}

impl Drop for Tools {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

// Faults: a handled request whose word is missing or misspelt (the Hub
// refuses a page this agent answers), a word with no handler (the Hub
// offers a page that times out), a word or key the Hub does not know, an
// empty `cap_*` value, or a heartbeat without `agent_capability_mode=explicit`
// (the Hub then offers every page, as to a Go agent). Checked for a host
// with every tool, one with only `rpm` and one with none; on macOS the
// `PATH` changes nothing.
#[test]
fn every_handler_has_its_word_and_every_word_a_handler() {
    let full = Tools::new(
        "full",
        &["systemctl", "apt-get", "dpkg-query", "journalctl"],
    );
    let rpm_only = Tools::new("rpm-only", &["rpm"]);
    let bare = Tools::new("bare", &[]);
    for search_path in [full.path(), rpm_only.path(), bare.path()] {
        check_host(&search_path);
    }
}

fn check_host(search_path: &str) {
    let features = features(search_path);
    let handled: BTreeSet<&str> = features.message_types().into_iter().collect();
    let advertised = features.advertised();
    let metadata = advertised.metadata;
    let capabilities = advertised.capabilities;
    let mode = metadata.get("agent_capability_mode").map(String::as_str);
    assert_eq!(mode, Some("explicit"), "{search_path}");
    for request in &handled {
        if let Some((_, key, token)) = HUB_WORDS.iter().find(|(r, _, _)| r == request) {
            let value = metadata.get(*key).map_or("", String::as_str);
            assert!(
                value.split(',').any(|t| t == *token),
                "{request} is handled but {key}={value:?} does not say {token}"
            );
        } else if let Some((_, cap)) = HUB_CAPABILITIES.iter().find(|(r, _)| r == request) {
            assert!(
                capabilities.iter().any(|c| c == cap),
                "{request} is handled but capabilities={capabilities:?} does not say {cap}"
            );
        } else {
            panic!("{request} is handled but the Hub has no word for it");
        }
    }
    for cap in &capabilities {
        let (request, _) = HUB_CAPABILITIES
            .iter()
            .find(|(_, c)| *c == cap.as_str())
            .unwrap_or_else(|| {
                panic!("capabilities={capabilities:?}: {cap:?} is not a Hub capability")
            });
        assert!(
            handled.contains(request),
            "capability {cap} is advertised but {request} has no handler"
        );
    }
    for (key, value) in &metadata {
        if key == "agent_capability_mode" || key == "agent_edition" || key.starts_with("tailscale_")
        {
            continue;
        }
        if let Some((_, allowed)) = BACKENDS.iter().find(|(name, _)| name == key) {
            assert!(allowed.contains(&value.as_str()), "{key}={value}");
            continue;
        }
        assert!(key.starts_with("cap_"), "unknown advertised key {key}");
        for token in value.split(',') {
            if NO_REQUEST.contains(&(key.as_str(), token)) {
                continue;
            }
            let (request, _, _) = HUB_WORDS
                .iter()
                .find(|(_, k, t)| k == key && *t == token)
                .unwrap_or_else(|| panic!("{key}={value:?}: {token:?} is not a Hub word"));
            assert!(
                handled.contains(request),
                "{key}={token} is advertised but {request} has no handler"
            );
        }
    }
}

/// Checks a Linux host's whole advertisement and its handlers: what every
/// Linux host sends and handles, plus `words_too` and `handled_too`.
#[cfg(target_os = "linux")]
fn assert_linux_host(tools: &Tools, words_too: &[(&str, &str)], handled_too: &[&str]) {
    let has_power = std::fs::metadata("/usr/bin/systemctl").is_ok_and(|m| !m.is_dir());
    let built = features(&tools.path());
    let advertised = built.advertised();
    let got_words: Vec<(String, String)> = advertised.metadata.into_iter().collect();
    let mut want: Vec<(String, String)> = [
        ("agent_capability_mode", "explicit"),
        ("cap_commands", "run"),
        ("cap_disks", "list"),
        ("cap_processes", "list,kill"),
        ("cap_schedules", "list"),
        ("cap_settings", "apply"),
        ("cap_ssh_keys", "manage"),
        ("cap_users", "list"),
        ("cap_web_services", "sync"),
        ("cap_wol", "send"),
        ("network_backend", "ifconfig"),
        ("terminal_reports_tmux_detach", "true"),
    ]
    .iter()
    .chain(words_too)
    .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
    .collect();
    if has_power {
        want.push(("power_actions".to_owned(), "reboot,shutdown".to_owned()));
    }
    want.sort();
    assert_eq!(got_words, want, "{}", tools.path());

    let mut want_caps = vec!["files".to_owned(), "terminal".to_owned()];
    if has_power {
        want_caps.push("power".to_owned());
    }
    let mut got_caps = advertised.capabilities;
    got_caps.sort();
    want_caps.sort();
    assert_eq!(got_caps, want_caps, "{}", tools.path());

    let mut handled = built.message_types();
    handled.sort_unstable();
    let mut want_handled = vec![
        "agent.settings.apply",
        "command.request",
        "cron.list",
        "disk.list",
        "file.copy",
        "file.delete",
        "file.list",
        "file.mkdir",
        "file.read",
        "file.rename",
        "file.search",
        "file.write",
        "network.list",
        "process.kill",
        "process.list",
        "ssh_key.install",
        "ssh_key.remove",
        "terminal.close",
        "terminal.data",
        "terminal.probe",
        "terminal.resize",
        "terminal.start",
        "terminal.tmux.kill",
        "users.list",
        "webservice.sync",
        "wol.send",
    ];
    if has_power {
        want_handled.push("power.action");
    }
    want_handled.extend(handled_too);
    want_handled.sort_unstable();
    assert_eq!(handled, want_handled, "{}", tools.path());
}

// Faults: the Linux agent leaves out a page it answers or names one it
// does not (actions whose tool is missing; a `rpm`-only host advertising
// `package.action`), sends `cap_services=""` or `cap_packages=""`, sends
// an edition (the console would say "Monitoring only"), or names another
// backend than Go's.
#[cfg(target_os = "linux")]
#[test]
fn linux_sends_the_words_of_the_pages_it_answers() {
    let full = Tools::new(
        "words-full",
        &[
            "systemctl",
            "apt-get",
            "dpkg-query",
            "journalctl",
            "netplan",
        ],
    );
    assert_linux_host(
        &full,
        &[
            ("cap_logs", "stored,query,stream"),
            ("cap_network", "list,action"),
            ("cap_packages", "list,action"),
            ("cap_services", "list,action"),
            ("log_backend", "journalctl"),
            ("network_action_backend", "netplan"),
            ("package_backend", "apt-get"),
            ("service_backend", "systemd"),
        ],
        &[
            "journal.query",
            "network.action",
            "package.action",
            "package.list",
            "service.action",
            "service.list",
        ],
    );
    let rpm_only = Tools::new("words-rpm", &["rpm", "nmcli"]);
    assert_linux_host(
        &rpm_only,
        &[
            ("cap_logs", "stored"),
            ("cap_network", "list,action"),
            ("cap_packages", "list"),
            ("log_backend", "none"),
            ("network_action_backend", "nmcli"),
            ("package_backend", "rpm"),
            ("service_backend", "none"),
        ],
        &["network.action", "package.list"],
    );
    let bare = Tools::new("words-bare", &[]);
    assert_linux_host(
        &bare,
        &[
            ("cap_logs", "stored"),
            ("cap_network", "list"),
            ("log_backend", "none"),
            ("network_action_backend", "none"),
            ("package_backend", "none"),
            ("service_backend", "none"),
        ],
        &[],
    );
}

// Faults: the logs page advertises `query` or `stream` on a host without
// journalctl (the Hub offers a query that can only fail), drops `stream`
// or `stored` where Go sends them, or names another backend than Go's; the
// live stream is off by default (Go streams unless
// LABTETHER_LOG_STREAM_ENABLED=false) or stays on when turned off.
#[cfg(target_os = "linux")]
#[test]
fn logs_advertise_as_go() {
    let meta = |search_path: &str| {
        let features = features(search_path);
        let get = |key: &str| features.advertised().metadata.get(key).cloned();
        (get("cap_logs"), get("log_backend"))
    };
    let with = Tools::new("journal", &["journalctl"]);
    let without = Tools::new("no-journal", &[]);
    let some = |a: &str, b: &str| (Some(a.to_owned()), Some(b.to_owned()));
    assert_eq!(
        meta(&with.path()),
        some("stored,query,stream", "journalctl")
    );
    assert_eq!(meta(&without.path()), some("stored", "none"));
    // The web service report runs on every Linux build, as Go's.
    assert_eq!(
        features(&with.path()).producer_names(),
        ["web-services", "log-stream"]
    );
    let off = features_with(&with.path(), &[("LABTETHER_LOG_STREAM_ENABLED", "false")]);
    assert_eq!(off.producer_names(), ["web-services"]);
}
