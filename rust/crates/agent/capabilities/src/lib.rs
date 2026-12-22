//! The LabTether Rust agent's features, one module per device page. Each
//! module has a `register` function that adds its Hub request handlers to
//! a [`Features`] value (with [`Features::on_request`]); registering a
//! handler advertises the Hub's word for it (`cap_disks=list`, ...), and a
//! page adds only host keys such as `service_backend` itself (with
//! [`Features::advertise`]). The binary passes the result to
//! `Agent::start_with`; `core` knows no feature.
//!
//! A page registers its handler only where it answers: without `systemctl`
//! there is no services list, so the Hub does not offer it.
//!
//! Adding a page: write `src/<page>.rs` with
//! `pub fn register(features: &mut Features, settings: &Settings)`, put
//! its platform reads in `labtether-agent-platform`, and add one line to
//! [`PAGES`]. The token check and the worker bound in `core` apply to it
//! without further code. A request with no row in `core`'s `offers.rs`
//! cannot be registered: add the Hub's word there, and to the table in
//! `tests/advertised.rs`. A page that starts a program goes in
//! [`COMMAND_PAGES`] instead and is also given the [`Commands`] it must
//! start programs through. A page that sends messages the Hub did not ask
//! for adds a producer with [`Features::on_start`] (the logs page's live
//! stream, the Docker inventory, which registers no handler at all, and
//! the web service report, whose only handler is the page's sync).
//!
//! On macOS the agent is the monitoring edition the Mac App Store app
//! bundles (`agent_edition=monitoring`): it runs in the App Sandbox and
//! starts no program. Only the pages that work there are built in: disks
//! and network interfaces. The process list is Linux only (the sandbox
//! refuses `/bin/ps`, and macOS has no `/proc`); `tests/macos_pages.rs`
//! holds that line. Linux sends no edition: the Hub and the console show
//! none for an agent without the key.

#![forbid(unsafe_code)]

mod commands;
#[cfg(target_os = "linux")]
mod connectors;
#[cfg(target_os = "linux")]
mod cron;
mod disks;
#[cfg(target_os = "linux")]
mod docker;
#[cfg(target_os = "linux")]
mod files;
#[cfg(target_os = "linux")]
mod logs;
mod network;
#[cfg(target_os = "linux")]
mod packages;
#[cfg(target_os = "linux")]
mod power;
#[cfg(target_os = "linux")]
mod process_stop;
#[cfg(target_os = "linux")]
mod processes;
#[cfg(target_os = "linux")]
mod remote_command;
#[cfg(target_os = "linux")]
mod services;
#[cfg(target_os = "linux")]
mod settings;
#[cfg(target_os = "linux")]
mod ssh_keys;
#[cfg(target_os = "linux")]
mod tailscale;
#[cfg(target_os = "linux")]
mod terminal;
#[cfg(target_os = "linux")]
mod users;
#[cfg(target_os = "linux")]
mod webservices;
pub mod windows_caps;
#[cfg(target_os = "windows")]
mod windows_pages;
#[cfg(target_os = "linux")]
mod wol;

use std::sync::Arc;

use labtether_agent_config::Settings;
use labtether_agent_core::Features;
use labtether_agent_core::v3_loop::{V3FileService, V3StackService, V3Terminals};

pub use commands::Commands;
#[cfg(target_os = "linux")]
pub use docker::test_endpoint as test_docker_endpoint;

/// One registration function per page, in no particular order.
pub const PAGES: &[fn(&mut Features, &Settings)] = &[
    disks::register,
    network::register,
    #[cfg(target_os = "windows")]
    windows_pages::register,
    #[cfg(target_os = "linux")]
    processes::register,
    #[cfg(target_os = "linux")]
    connectors::register,
    #[cfg(target_os = "linux")]
    ssh_keys::register,
    #[cfg(target_os = "linux")]
    wol::register,
];

/// The Docker page, then the web service page, which lists containers
/// through the Docker page's engine when that one runs.
#[cfg(target_os = "linux")]
fn containers(features: &mut Features, settings: &Settings, commands: &Commands) {
    let docker = docker::register(features, settings, commands);
    webservices::register(features, settings, docker);
}

/// The Files page, then Runtime Settings, which updates `files_root_mode`
/// live on the Files manager when pushed by the Hub.
#[cfg(target_os = "linux")]
fn files_and_settings(features: &mut Features, settings: &Settings, commands: &Commands) {
    let manager = files::register(features, settings);
    settings::register(features, settings, commands, manager);
}

/// The pages that start programs, each given the command rules. Linux
/// only: the macOS edition starts no program.
#[cfg(target_os = "linux")]
pub const COMMAND_PAGES: &[fn(&mut Features, &Settings, &Commands)] = &[
    containers,
    cron::register,
    files_and_settings,
    logs::register,
    network::register_actions,
    packages::register,
    power::register,
    remote_command::register,
    services::register,
    tailscale::register,
    terminal::register,
    users::register,
];

/// Every feature in this build.
pub fn all(settings: &Settings, commands: &Commands) -> Features {
    let mut features = Features::new();
    for register in PAGES {
        register(&mut features, settings);
    }
    #[cfg(target_os = "linux")]
    for register in COMMAND_PAGES {
        register(&mut features, settings, commands);
    }
    #[cfg(not(target_os = "linux"))]
    let _ = commands;
    #[cfg(target_os = "macos")]
    features.monitoring_edition();
    features
}

/// The shells a v3 Hub may open on this device; `None` where the agent starts
/// no shell.
pub fn hub_terminals(commands: &Commands) -> Option<Arc<dyn V3Terminals>> {
    #[cfg(target_os = "linux")]
    return terminal::HubTerminals::new(Arc::clone(&commands.policy))
        .map(|shells| Arc::new(shells) as Arc<dyn V3Terminals>);
    #[cfg(not(target_os = "linux"))]
    {
        let _ = commands;
        None
    }
}

/// The pages behind the commands a v3 Hub sends: the device lists, services,
/// packages and power. The other pages speak only the older protocol.
pub fn hub_commands(settings: &Settings, commands: &Commands) -> Features {
    let mut features = Features::new();
    disks::register(&mut features, settings);
    network::register(&mut features, settings);
    #[cfg(target_os = "windows")]
    windows_pages::register(&mut features, settings);
    #[cfg(target_os = "linux")]
    {
        processes::register_list(&mut features, settings);
        process_stop::register(&mut features, settings, commands);
        logs::register_query(&mut features, commands);
        cron::register(&mut features, settings, commands);
        packages::register(&mut features, settings, commands);
        power::register(&mut features, settings, commands);
        services::register(&mut features, settings, commands);
        users::register(&mut features, settings, commands);
    }
    #[cfg(not(target_os = "linux"))]
    let _ = commands;
    features
}

/// What reads and changes files for a v3 Hub. `None` where this agent cannot.
pub fn hub_files(settings: &Settings) -> Option<Arc<dyn V3FileService>> {
    #[cfg(target_os = "linux")]
    return Some(Arc::new(files::hub::HubFiles::new(settings)));
    #[cfg(not(target_os = "linux"))]
    {
        let _ = settings;
        None
    }
}

/// What runs Compose stacks for a v3 Hub. `None` where this agent cannot.
pub fn hub_stacks(settings: &Settings, commands: &Commands) -> Option<Arc<dyn V3StackService>> {
    #[cfg(target_os = "linux")]
    return docker::stacks::HubStacks::new(settings, commands)
        .map(|stacks| Arc::new(stacks) as Arc<dyn V3StackService>);
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (settings, commands);
        None
    }
}

#[cfg(test)]
mod tests;
