//! The LabTether Rust agent's features, one module per device page. Each
//! module has a `register` function that adds its Hub request handlers to
//! a [`Features`] value (with [`Features::on_request`]); registering a
//! handler advertises the Hub's word for it (`cap_disks=list`, ...), and a
//! page adds only host keys such as `service_backend` itself (with
//! [`Features::advertise`]). The binary passes the result to
//! `Agent::start_with`; `core` knows no feature.
//!
//! A page registers its handler only where it answers: without `systemctl`
//! (Linux), `launchctl` (macOS), or SCM (Windows) there is no services list,
//! so the Hub does not offer it.

#![forbid(unsafe_code)]

mod commands;
#[cfg(target_os = "linux")]
mod connectors;
#[cfg(target_os = "linux")]
mod cron;
mod device_command;
mod disks;
mod docker;
mod files;
#[cfg(target_os = "linux")]
mod logs;
mod network;
mod own_counts;
mod packages;
mod power;
mod process_stop;
#[cfg(unix)]
mod processes;
#[cfg(target_os = "linux")]
mod remote_command;
#[cfg(target_os = "linux")]
mod services;
mod services_macos;
#[cfg(target_os = "linux")]
mod settings;
#[cfg(target_os = "linux")]
mod ssh_keys;
#[cfg(target_os = "linux")]
mod tailscale;
mod terminal;
#[cfg(target_os = "linux")]
mod users;
pub mod windows_caps;
#[cfg(target_os = "windows")]
mod windows_pages;
mod wol;

use std::sync::Arc;

use labtether_agent_config::Settings;
use labtether_agent_core::Features;
use labtether_agent_core::v3_loop::{V3FileService, V3LogReader, V3StackService, V3Terminals};

pub use commands::Commands;
pub use device_command::DeviceCommands;
pub use docker::test_endpoint as test_docker_endpoint;
pub use own_counts::OwnCounts;

/// One registration function per page that needs no command rules.
pub const PAGES: &[fn(&mut Features, &Settings)] = &[
    disks::register,
    network::register,
    #[cfg(target_os = "windows")]
    windows_pages::register,
    #[cfg(unix)]
    processes::register,
    #[cfg(target_os = "linux")]
    connectors::register,
    #[cfg(target_os = "linux")]
    ssh_keys::register,
    #[cfg(target_os = "linux")]
    wol::register,
];

/// The Files page, plus Runtime Settings on Linux which updates
/// `files_root_mode` live on the Files manager when pushed by the Hub.
fn files_and_settings(features: &mut Features, settings: &Settings, commands: &Commands) {
    let manager = files::register(features, settings);
    #[cfg(target_os = "linux")]
    settings::register(features, settings, commands, manager);
    #[cfg(not(target_os = "linux"))]
    let _ = (commands, manager);
}

/// The pages that start programs, each given the command rules.
pub const COMMAND_PAGES: &[fn(&mut Features, &Settings, &Commands)] = &[
    docker::register,
    #[cfg(target_os = "linux")]
    cron::register,
    files_and_settings,
    #[cfg(target_os = "linux")]
    logs::register,
    #[cfg(target_os = "linux")]
    network::register_actions,
    packages::register,
    power::register,
    #[cfg(target_os = "linux")]
    remote_command::register,
    #[cfg(target_os = "linux")]
    services::register,
    #[cfg(target_os = "macos")]
    services_macos::register,
    #[cfg(target_os = "linux")]
    tailscale::register,
    terminal::register,
    #[cfg(target_os = "linux")]
    users::register,
];

/// Every feature in this build.
pub fn all(settings: &Settings, commands: &Commands) -> Features {
    let mut features = Features::new();
    for register in PAGES {
        register(&mut features, settings);
    }
    for register in COMMAND_PAGES {
        register(&mut features, settings, commands);
    }
    features
}

/// The shells a v3 Hub may open on this device; `None` where the agent starts
/// no shell.
pub fn hub_terminals(commands: &Commands) -> Option<Arc<dyn V3Terminals>> {
    terminal::HubTerminals::new(Arc::clone(&commands.policy))
        .map(|shells| Arc::new(shells) as Arc<dyn V3Terminals>)
}

/// The pages behind the commands a v3 Hub sends: the device lists, process
/// stop, services, packages, power, and waking another device.
pub fn hub_commands(settings: &Settings, commands: &Commands) -> Features {
    let mut features = Features::new();
    disks::register(&mut features, settings);
    network::register(&mut features, settings);
    #[cfg(unix)]
    processes::register_list(&mut features, settings);
    #[cfg(target_os = "windows")]
    windows_pages::register(&mut features, settings);
    process_stop::register(&mut features, settings, commands);
    packages::register(&mut features, settings, commands);
    power::register(&mut features, settings, commands);
    wol::register(&mut features, settings);
    #[cfg(target_os = "macos")]
    services_macos::register(&mut features, settings, commands);
    #[cfg(target_os = "linux")]
    {
        logs::register_query(&mut features, commands);
        cron::register(&mut features, settings, commands);
        services::register(&mut features, settings, commands);
        users::register(&mut features, settings, commands);
    }
    features
}

/// What reads and changes files for a v3 Hub.
pub fn hub_files(settings: &Settings) -> Option<Arc<dyn V3FileService>> {
    Some(Arc::new(files::hub::HubFiles::new(settings)))
}

/// What reads the system log for a v3 Hub. `None` where there is no journal or
/// `LABTETHER_LOG_STREAM_ENABLED` is `false`.
pub fn hub_logs(settings: &Settings, commands: &Commands) -> Option<Arc<dyn V3LogReader>> {
    #[cfg(target_os = "linux")]
    return logs::hub::HubLogs::new(settings, commands)
        .map(|logs| Arc::new(logs) as Arc<dyn V3LogReader>);
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (settings, commands);
        None
    }
}

/// What runs Compose stacks for a v3 Hub. `None` where Docker is disabled or
/// the endpoint cannot be configured.
pub fn hub_stacks(settings: &Settings, commands: &Commands) -> Option<Arc<dyn V3StackService>> {
    docker::stacks::HubStacks::new(settings, commands)
        .map(|stacks| Arc::new(stacks) as Arc<dyn V3StackService>)
}

#[cfg(test)]
mod tests;
