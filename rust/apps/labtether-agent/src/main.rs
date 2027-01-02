//! The LabTether Rust agent for Linux, macOS and Windows: reads its settings
//! once, builds its features, starts the Hub connection, and stops cleanly on
//! SIGTERM, Ctrl-C or when the process named by `LABTETHER_PARENT_PID` is gone.

#![forbid(unsafe_code)]

mod cli;
mod cli_help;
mod healthcheck;
mod logger;
mod parent;
mod v3_actions;
mod v3_app;
mod v3_configure;
mod v3_exec;
mod v3_metrics;
mod v3_mode;
mod v3_setup;
mod v3_status;
mod v3_update;
mod v3_url;
mod windows_host;
mod windows_service;

use std::process::ExitCode;

use labtether_agent_config::{ConfigWarning, Environment, HostFacts};
use labtether_agent_core::{Agent, Timing};
#[cfg(unix)]
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::watch;

/// Set at build time with `LABTETHER_AGENT_VERSION=...`; else the crate version.
const VERSION: &str = match option_env!("LABTETHER_AGENT_VERSION") {
    Some(version) => version,
    None => env!("CARGO_PKG_VERSION"),
};

/// The kernel's host name, as Go's `os.Hostname` reads it on Linux.
#[cfg(target_os = "linux")]
fn hostname() -> String {
    ["/proc/sys/kernel/hostname", "/etc/hostname"]
        .iter()
        .find_map(|path| std::fs::read_to_string(path).ok())
        .map(|name| name.trim().to_owned())
        .unwrap_or_default()
}

/// The kernel's host name, as Go's `os.Hostname` reads it on macOS
/// (`sysctl kern.hostname`).
#[cfg(target_os = "macos")]
fn hostname() -> String {
    labtether_agent_platform::host_name().trim().to_owned()
}

/// The host name on Windows (`COMPUTERNAME` / platform reader).
#[cfg(target_os = "windows")]
fn hostname() -> String {
    windows_host::windows_hostname()
}

fn log_warning(warning: &ConfigWarning) {
    match warning {
        ConfigWarning::SettingsFile(error) => log::warn!("agent-config.json not used: {error}"),
        ConfigWarning::EnrollmentTokenFile { path, error } => {
            log::warn!(
                "cannot read the enrollment token file {}: {error}",
                path.display()
            )
        }
        ConfigWarning::UnknownLogLevel(raw) => {
            log::warn!("unknown LABTETHER_LOG_LEVEL {raw:?}; using info")
        }
    }
}

/// The command rules every page that starts a program goes through, built
/// once from the settings and the environment read at start.
fn commands(
    settings: &labtether_agent_config::Settings,
    env: &Environment,
) -> labtether_agent_capabilities::Commands {
    #[cfg(target_os = "macos")]
    let env_owned = with_macos_homebrew_path(env);
    #[cfg(target_os = "macos")]
    let env = &env_owned;
    let policy = labtether_agent_security::CommandPolicy::new(&settings.command_security, env);
    labtether_agent_capabilities::Commands::new(policy)
}

/// LaunchAgents and LaunchDaemons inherit a minimal `PATH` that omits Homebrew
/// on Apple Silicon (`/opt/homebrew/bin`) and Intel (`/usr/local/bin`).
#[cfg(target_os = "macos")]
fn with_macos_homebrew_path(env: &Environment) -> Environment {
    let mut pairs: Vec<(String, String)> = env
        .raw_pairs()
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect();
    let current = env.raw("PATH").unwrap_or("");
    let mut dirs: Vec<&str> = current.split(':').filter(|s| !s.is_empty()).collect();
    for extra in ["/opt/homebrew/bin", "/usr/local/bin"] {
        if !dirs.contains(&extra) && std::path::Path::new(extra).is_dir() {
            dirs.push(extra);
        }
    }
    let merged = dirs.join(":");
    if let Some((_, value)) = pairs.iter_mut().find(|(k, _)| k == "PATH") {
        *value = merged;
    } else if !merged.is_empty() {
        pairs.push(("PATH".to_owned(), merged));
    }
    Environment::from_pairs(pairs)
}

#[cfg(unix)]
async fn wait_for_signal() {
    let Ok(mut terminate) = signal(SignalKind::terminate()) else {
        let _ = tokio::signal::ctrl_c().await;
        return;
    };
    tokio::select! {
        _ = terminate.recv() => {}
        _ = tokio::signal::ctrl_c() => {}
    }
}

#[cfg(not(unix))]
async fn wait_for_signal() {
    windows_host::wait_for_windows_shutdown().await;
}

fn main() -> ExitCode {
    let raw_args: Vec<String> = std::env::args().skip(1).collect();
    let (cli_args, _force_console) = cli::split_runtime_args(&raw_args);
    if cli_args.len() == 1
        && matches!(
            cli_args[0].trim().to_ascii_lowercase().as_str(),
            "-v" | "--version"
        )
    {
        println!("labtether-agent-rs {VERSION}");
        return ExitCode::SUCCESS;
    }
    if v3_update::is_start_guard(&cli_args) {
        labtether_agent_update::guard::run_as_previous();
        return ExitCode::SUCCESS;
    }
    // Runs as the person who is signed in, who cannot read the settings of the agent.
    if cli_args == ["screen"] {
        #[cfg(feature = "screen")]
        {
            logger::init(labtether_agent_config::LogLevel::Info);
            return labtether_agent_screen::run();
        }
        #[cfg(not(feature = "screen"))]
        {
            return labtether_agent_platform::screen::run_sibling_screen_helper();
        }
    }
    let hub_env = v3_setup::load_environment(!cli_args.is_empty());
    match cli_args.first().map(String::as_str) {
        #[cfg(unix)]
        Some("app") => return v3_app::run(&cli_args[1..]),
        Some("status") => return v3_status::run(&cli_args[1..], &hub_env),
        Some("trust-hub") => {
            let strict_pq = !matches!(hub_env.get("LABTETHER_TLS_STRICT_PQ"), Some("false" | "0"));
            return v3_setup::run_trust_hub(&cli_args[1..], strict_pq);
        }
        Some("configure") => return v3_configure::configure(&cli_args[1..], &hub_env),
        Some("restart") => return v3_configure::restart(&cli_args[1..], &hub_env),
        Some("update") => return v3_update::run_by_hand(&cli_args[1..]),
        _ => {}
    }
    if let Some(code) = healthcheck::maybe_run(&cli_args, &hub_env) {
        return code;
    }
    #[cfg(target_os = "windows")]
    match windows_host::parse_windows_service_args(&cli_args) {
        Ok(Some(windows_host::WindowsServiceCommand::Run { service_name })) => {
            return windows_service::run_windows_service(&service_name);
        }
        Ok(Some(windows_host::WindowsServiceCommand::Status { service_name })) => {
            match labtether_agent_platform::windows::query_windows_service_state(&service_name) {
                Ok(state) => {
                    println!("{service_name}: {}", state.as_str());
                    return ExitCode::SUCCESS;
                }
                Err(err) => {
                    eprintln!("labtether-agent-rs: failed to query {service_name}: {err}");
                    return ExitCode::FAILURE;
                }
            }
        }
        Ok(Some(windows_host::WindowsServiceCommand::PrintInstallHint {
            service_name,
            binary_path,
        })) => match windows_host::format_sc_create_command(&service_name, &binary_path) {
            Ok(argv) => {
                println!("{}", argv.join(" "));
                return ExitCode::SUCCESS;
            }
            Err(err) => {
                eprintln!("labtether-agent-rs: {err}");
                return ExitCode::FAILURE;
            }
        },
        Ok(None) => {}
        Err(err) => {
            eprintln!("labtether-agent-rs: {err}");
            return ExitCode::FAILURE;
        }
    }
    let host_name = hostname();
    if cli_args.is_empty() {
        let updates = v3_update::AgentUpdates::begin(&hub_env, VERSION);
        match v3_mode::v3_config_from(&hub_env, &host_name, VERSION) {
            Ok(Some(v3_cfg)) => return start_v3_runtime(v3_cfg, updates, &hub_env, &host_name),
            Ok(None) => {}
            Err(error) => {
                eprintln!("labtether-agent-rs: {error}");
                return ExitCode::FAILURE;
            }
        }
    }
    let host = HostFacts {
        hostname: host_name,
        version: VERSION.to_owned(),
    };
    let env = Environment::from_process();
    let loaded = match labtether_agent_config::load(&env, &host) {
        Ok(loaded) => loaded,
        Err(error) => {
            eprintln!("labtether-agent-rs: {error}");
            return ExitCode::FAILURE;
        }
    };
    if let Some(code) = cli::handle(&loaded.settings, &hub_env, &cli_args) {
        return code;
    }
    let runtime = match build_runtime() {
        Ok(rt) => rt,
        Err(error) => {
            eprintln!("labtether-agent-rs: failed to start runtime: {error}");
            return ExitCode::FAILURE;
        }
    };
    runtime.block_on(run_daemon(loaded, env))
}

fn build_runtime() -> std::io::Result<tokio::runtime::Runtime> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
}

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub(crate) enum V3StopReason {
    Stopped,
    RestartForUpdate,
    Failed,
}

fn start_v3_runtime(
    cfg: v3_mode::V3RuntimeConfig,
    updates: v3_update::AgentUpdates,
    env: &Environment,
    host_name: &str,
) -> ExitCode {
    logger::init(cfg.log_level);
    match start_v3_runtime_with_stop(cfg, updates, env, host_name, wait_for_signal()) {
        V3StopReason::Stopped | V3StopReason::RestartForUpdate => ExitCode::SUCCESS,
        V3StopReason::Failed => ExitCode::FAILURE,
    }
}

pub(crate) fn start_v3_runtime_with_stop<F>(
    cfg: v3_mode::V3RuntimeConfig,
    updates: v3_update::AgentUpdates,
    env: &Environment,
    host_name: &str,
    stop_future: F,
) -> V3StopReason
where
    F: std::future::Future<Output = ()>,
{
    let host = HostFacts {
        hostname: host_name.to_owned(),
        version: VERSION.to_owned(),
    };
    let mut settings = match labtether_agent_config::load(env, &host) {
        Ok(loaded) => loaded.settings,
        Err(error) => {
            log::error!("{error}");
            eprintln!("labtether-agent-rs: {error}");
            return V3StopReason::Failed;
        }
    };
    v3_setup::protect_own_files(&mut settings, env);
    let transport = &cfg.transport;
    let rules = commands(&settings, env);
    let settings_file = v3_setup::settings_file(env).display().to_string();
    let written = labtether_agent_capabilities::DeviceCommands::new(&rules, settings_file);
    let actions = v3_actions::HubActions::new(&settings, &rules, transport.asset_id.clone());
    let counts = labtether_agent_capabilities::OwnCounts::new(&settings, &rules);
    let file = v3_status::to_write(env);
    let status = v3_status::StatusFile::new(file, &transport.asset_id, &transport.url, VERSION)
        .updates_itself(updates.updates_itself())
        .with_counts(v3_status::Counted::start(counts));
    let runtime = match build_runtime() {
        Ok(rt) => rt,
        Err(error) => {
            log::error!("failed to start runtime: {error}");
            eprintln!("labtether-agent-rs: failed to start runtime: {error}");
            return V3StopReason::Failed;
        }
    };
    runtime.block_on(run_v3_daemon_with_stop(
        cfg,
        actions,
        written,
        status,
        updates,
        stop_future,
    ))
}

async fn run_v3_daemon_with_stop<F>(
    cfg: v3_mode::V3RuntimeConfig,
    actions: v3_actions::HubActions,
    written: labtether_agent_capabilities::DeviceCommands,
    status: v3_status::StatusFile,
    updates: v3_update::AgentUpdates,
    stop_future: F,
) -> V3StopReason
where
    F: std::future::Future<Output = ()>,
{
    let (shutdown, receiver) = watch::channel(false);
    let mut task = tokio::spawn(v3_mode::run_v3(
        cfg,
        actions,
        written,
        status,
        updates.clone(),
        receiver,
    ));
    tokio::select! {
        result = &mut task => {
            match result {
                Ok(code) if code == ExitCode::SUCCESS => V3StopReason::Stopped,
                _ => V3StopReason::Failed,
            }
        }
        () = stop_future => {
            log::info!("stopping v3 agent");
            updates.stop_waiting();
            let _ = shutdown.send(true);
            let _ = task.await;
            V3StopReason::Stopped
        }
        () = updates.restart_wanted() => {
            let _ = shutdown.send(true);
            let _ = task.await;
            V3StopReason::RestartForUpdate
        }
    }
}

async fn run_daemon(loaded: labtether_agent_config::Loaded, env: Environment) -> ExitCode {
    logger::init(loaded.settings.log_level);
    loaded.warnings.iter().for_each(log_warning);
    // Go checks the parent before anything else runs: a wrapper that set
    // one must not end up with an orphan agent.
    let parent_pid = match parent::check(
        loaded.settings.parent_pid,
        std::process::id(),
        parent::probe,
    ) {
        Ok(pid) => pid,
        Err(error) => {
            log::error!("parent lifecycle unavailable: {error}");
            return ExitCode::FAILURE;
        }
    };
    if !loaded.settings.ignored_app_variables.is_empty() {
        log::debug!(
            "set but not used by this agent: {}",
            loaded.settings.ignored_app_variables.join(", ")
        );
    }
    if loaded.settings.allow_insecure_transport {
        log::warn!("insecure transport is allowed (LABTETHER_ALLOW_INSECURE_TRANSPORT=true)");
    }
    log::info!(
        "labtether-agent-rs {VERSION} starting as {}",
        loaded.settings.asset_id
    );

    let features =
        labtether_agent_capabilities::all(&loaded.settings, &commands(&loaded.settings, &env));
    let agent = match Agent::start_with(loaded.settings, Timing::default(), features).await {
        Ok(agent) => agent,
        Err(error) => {
            log::error!("cannot start: {error}");
            return ExitCode::FAILURE;
        }
    };
    let (shutdown, receiver) = watch::channel(false);
    let run = tokio::spawn(agent.run(receiver));
    let parent_gone = async {
        match parent_pid {
            Some(pid) => {
                parent::wait_gone(pid, parent::POLL, parent::probe).await;
                log::info!("configured parent PID {pid} exited; stopping");
            }
            None => std::future::pending().await,
        }
    };
    tokio::select! {
        () = wait_for_signal() => log::info!("stopping"),
        () = parent_gone => {}
    }
    let _ = shutdown.send(true);
    let _ = run.await;
    ExitCode::SUCCESS
}
