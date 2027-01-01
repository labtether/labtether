//! Thin entry point for the LabTether Rust hub server.

mod addon_init;
mod auto_certs;
mod device_token;
mod encryption_key;
mod env_bootstrap;
mod first_start;
mod import_v2;
mod web;

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use labtether_hub_db::cli_migrate::{parse_db_cli_command, run_db_cli_command};
use labtether_hub_db::{
    DatabaseTarget, InstanceLock, MemoryStore, PersistentStore, resolve_database_target,
};
use labtether_hub_server::acme::start_acme;
use labtether_hub_server::agent_updates::ReleaseSource;
use labtether_hub_server::daemons::alert_evaluator::{AlertEvaluatorConfig, AlertEvaluatorDaemon};
use labtether_hub_server::daemons::maintenance::{MaintenanceConfig, MaintenanceDaemon};
use labtether_hub_server::tailscale::{TailscaleServeUpdate, start_tailscale_tls};
use labtether_hub_server::{
    AppState, known_as, parse_healthcheck_args, router, run_healthcheck, serve_pq_tls,
    serve_pq_tls_with_resolver,
};
use tokio::net::TcpListener;
use tokio::sync::watch;

fn env_get(name: &str) -> Option<String> {
    std::env::var(name).ok()
}

fn non_empty_env(name: &str) -> Option<String> {
    env_bootstrap::non_empty_env_with(&env_get, name)
}

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match addon_init::parse_addon_init_args(&args) {
        Ok(Some(cfg)) => {
            if let Err(err) = addon_init::run_addon_init(&cfg).await {
                eprintln!("labtether-hub: addon-init failed: {err}");
                std::process::exit(1);
            }
            return;
        }
        Ok(None) => {}
        Err(err) => {
            eprintln!("labtether-hub: {err}");
            std::process::exit(2);
        }
    }
    let args = env_bootstrap::healthcheck_args_with_auto_ca(&env_get, args);
    match parse_healthcheck_args(&args) {
        Ok(Some(cfg)) => match run_healthcheck(&cfg).await {
            Ok(report) => {
                println!(
                    "ok version={} latency_ms={} strict_pq={}",
                    report.version, report.latency_ms, report.strict_pq
                );
                return;
            }
            Err(err) => {
                eprintln!("labtether-hub: healthcheck failed: {err}");
                std::process::exit(1);
            }
        },
        Ok(None) => {}
        Err(err) => {
            eprintln!("labtether-hub: {err}");
            std::process::exit(2);
        }
    }
    match parse_db_cli_command(&args) {
        Ok(Some(cmd)) => {
            let data_dir = encryption_key::data_folder(&env_get);
            let url = match resolve_database_target(
                non_empty_env("DATABASE_URL").as_deref(),
                &data_dir,
            ) {
                Ok(DatabaseTarget::Sqlite(u) | DatabaseTarget::Postgres(u)) => u,
                Ok(DatabaseTarget::Memory) => {
                    eprintln!(
                        "labtether-hub: database commands require SQLite or PostgreSQL, not memory://"
                    );
                    std::process::exit(2);
                }
                Err(err) => {
                    eprintln!("labtether-hub: {err}");
                    std::process::exit(2);
                }
            };
            match run_db_cli_command(&url, cmd).await {
                Ok(summary) => {
                    println!("{summary}");
                    return;
                }
                Err(err) => {
                    eprintln!("labtether-hub: database command failed: {err}");
                    std::process::exit(1);
                }
            }
        }
        Ok(None) => {}
        Err(err) => {
            eprintln!("labtether-hub: {err}");
            std::process::exit(2);
        }
    }

    if let Some(code) = import_v2::run(&args, &env_get).await {
        std::process::exit(code);
    }
    if let Some(code) = device_token::run(&args, &env_get).await {
        std::process::exit(code);
    }

    match first_start::without_a_command(&args) {
        Ok(None) => {}
        Ok(Some(version)) => {
            println!("{version}");
            return;
        }
        Err(err) => {
            eprintln!("labtether-hub: {err}");
            std::process::exit(2);
        }
    }

    let tls_material = env_bootstrap::resolve_tls_material_with(&env_get).unwrap_or_else(|err| {
        eprintln!("labtether-hub: {err}");
        std::process::exit(2);
    });
    let (tls_enabled, strict_pq, tailscale_tls) = match &tls_material {
        Some(mat) => (true, mat.strict_pq, mat.tailscale_tls),
        None => (false, false, false),
    };
    let addr =
        env_bootstrap::resolve_listen_addr_with(&env_get, tls_enabled).unwrap_or_else(|err| {
            eprintln!("labtether-hub: {err}");
            std::process::exit(2);
        });
    let tailscale_cfg = env_bootstrap::resolve_tailscale_config_with(
        &env_get,
        addr.port(),
        tls_enabled,
        tailscale_tls,
    )
    .unwrap_or_else(|err| {
        eprintln!("labtether-hub: {err}");
        std::process::exit(2);
    });
    let api_token = env_bootstrap::resolve_api_token_with(&env_get).unwrap_or_else(|err| {
        eprintln!("labtether-hub: {err}");
        std::process::exit(2);
    });
    let trusted_proxies =
        env_bootstrap::resolve_trusted_proxies_with(&env_get).unwrap_or_else(|err| {
            eprintln!("labtether-hub: {err}");
            std::process::exit(2);
        });
    let agent_token = std::env::var("LABTETHER_AGENT_TOKEN").unwrap_or_default();
    let demo_mode = env_bootstrap::parse_bool_env_with(&env_get, "LABTETHER_DEMO_MODE", false)
        .unwrap_or_else(|err| {
            eprintln!("labtether-hub: {err}");
            std::process::exit(2);
        });
    let demo_password = non_empty_env("LABTETHER_DEMO_PASSWORD");

    let state = if demo_mode {
        eprintln!("labtether-hub: demo mode enabled (read-only in-memory sample homelab)");
        let app_state = AppState::with_store_and_tls(
            Arc::new(MemoryStore::new()),
            &api_token,
            &agent_token,
            tls_enabled,
            strict_pq,
        )
        .with_trusted_proxies(trusted_proxies);
        if let Err(err) = app_state.enable_demo_mode(demo_password.as_deref()).await {
            eprintln!("labtether-hub: failed to initialize demo mode: {err}");
            std::process::exit(2);
        }
        app_state
    } else {
        let data_dir = encryption_key::data_folder(&env_get);
        let target = resolve_database_target(non_empty_env("DATABASE_URL").as_deref(), &data_dir)
            .unwrap_or_else(|err| {
                eprintln!("labtether-hub: {err}");
                std::process::exit(2);
            });
        match target {
            DatabaseTarget::Sqlite(url) | DatabaseTarget::Postgres(url) => {
                let backend = if labtether_hub_db::is_sqlite_url(&url) {
                    "sqlite (WAL mode)"
                } else {
                    "postgres"
                };
                let instance_lock = match InstanceLock::try_acquire(&url).await {
                    Ok(lock) => lock,
                    Err(err) => {
                        eprintln!("labtether-hub: {err}");
                        std::process::exit(1);
                    }
                };
                match PersistentStore::connect_and_migrate(&url).await {
                    Ok(store) => {
                        eprintln!("labtether-hub: store backend = {backend} (migrations applied)");
                        let app_state = AppState::with_database(
                            store,
                            &api_token,
                            &agent_token,
                            tls_enabled,
                            strict_pq,
                        )
                        .with_trusted_proxies(trusted_proxies);
                        app_state.attach_instance_lock(instance_lock).await;
                        if let Err(err) = encryption_key::prepare(&app_state, &env_get).await {
                            app_state.release_instance_lock().await;
                            eprintln!("labtether-hub: {err}");
                            std::process::exit(1);
                        }
                        if let Err(err) = app_state.hydrate_from_postgres().await {
                            app_state.release_instance_lock().await;
                            eprintln!(
                                "labtether-hub: failed to hydrate {backend} domain state: {err}"
                            );
                            std::process::exit(1);
                        }
                        app_state
                    }
                    Err(err) => {
                        instance_lock.release().await;
                        eprintln!("labtether-hub: failed to initialize {backend} store: {err}");
                        std::process::exit(1);
                    }
                }
            }
            DatabaseTarget::Memory => {
                eprintln!("labtether-hub: store backend = in-memory (DATABASE_URL=memory://)");
                let app_state = AppState::with_store_and_tls(
                    Arc::new(MemoryStore::new()),
                    &api_token,
                    &agent_token,
                    tls_enabled,
                    strict_pq,
                )
                .with_trusted_proxies(trusted_proxies);
                if let Err(err) = encryption_key::prepare(&app_state, &env_get).await {
                    eprintln!("labtether-hub: {err}");
                    std::process::exit(1);
                }
                app_state
            }
        }
    };

    if !demo_mode {
        first_start::create_admin_account(&state, &env_get).await;
    }

    let ca_pem = first_start::load_ca_pem(&env_get, tls_material.as_ref());
    state.parity().set_ca_pem(ca_pem.clone());
    state.tailscale().configure(tailscale_cfg.clone());
    let mut external_url = non_empty_env("LABTETHER_EXTERNAL_URL");
    if let Some(mode) = tailscale_cfg.initial_mode {
        let update = TailscaleServeUpdate {
            mode,
            port: tailscale_cfg.initial_port,
        };
        match state.tailscale().apply_serve("system", update).await {
            Ok(status) => {
                if let Some(url) = status.url {
                    eprintln!("labtether-hub: Tailscale {} active at {url}", mode.slug());
                    if external_url.is_none() {
                        external_url = Some(url);
                    }
                }
            }
            Err(err) => {
                eprintln!(
                    "labtether-hub: Tailscale {} startup setup failed: {}",
                    mode.slug(),
                    err.message()
                );
            }
        }
    }
    if let Some(address) = external_url.as_deref() {
        state.notifications().set_link(address);
    }
    let release_address = non_empty_env("LABTETHER_AGENT_RELEASE_URL");
    state.agent_updates().set_source(ReleaseSource::new(
        &encryption_key::data_folder(&env_get),
        release_address,
        None,
    ));

    let listener = TcpListener::bind(addr).await.unwrap_or_else(|err| {
        eprintln!("failed to bind {addr}: {err}");
        std::process::exit(1);
    });

    let (daemon_shutdown_tx, daemon_shutdown_rx) = watch::channel(false);
    let mut daemon_handles = Vec::new();

    if demo_mode {
        daemon_handles.push(labtether_hub_server::demo::spawn_keepalive(
            state.clone(),
            daemon_shutdown_rx.clone(),
        ));
    } else {
        // Wire AlertEvaluatorDaemon to live shared AlertingEngine and GroupManager.
        let alert_daemon = AlertEvaluatorDaemon::new(
            AlertEvaluatorConfig::default(),
            Arc::clone(state.store()),
            Arc::clone(state.alerting()),
            Arc::clone(state.groups()),
            state.events().clone(),
        )
        .with_measurements(Arc::clone(state.engine()));
        daemon_handles.push(alert_daemon.spawn(daemon_shutdown_rx.clone()));

        // Schedules, webhooks and health checks.
        daemon_handles.extend(state.spawn_workers(daemon_shutdown_rx.clone()));

        // Spawn CollectorDaemon sharing HubStore, TelemetryStore, and SyntheticRegistry.
        daemon_handles.push(
            state
                .collector()
                .clone()
                .spawn(Duration::from_secs(60), daemon_shutdown_rx.clone()),
        );
    }

    // Spawn cleanly-cancellable maintenance loops (sessions, retention).
    let maintenance = MaintenanceDaemon::new(
        MaintenanceConfig::default(),
        Arc::clone(state.auth().auth()),
        state.parity().clone(),
        Arc::clone(state.telemetry()),
        Arc::clone(state.synthetics()),
        Arc::clone(state.ops_control().settings()),
        state.pg_repos().cloned(),
    )
    .with_logs(state.admin().clone());
    daemon_handles.push(maintenance.spawn(daemon_shutdown_rx.clone()));

    // After a restored backup nothing may save what the Hub still has in memory.
    let (restore_hold, workers) = (state.restore_hold().clone(), daemon_shutdown_tx.clone());
    tokio::spawn(async move {
        restore_hold.restored().await;
        let _ = workers.send(true);
    });

    let shutdown_state = state.clone();
    let agents = Arc::clone(state.ws().agents());
    let stop_signal = async move {
        shutdown_signal().await;
        // Saves how far each run came, before the system ends the Hub for taking too long.
        agents.give_up_commands();
    };
    let app = web::PAGES.in_front_of(router(state.clone()));
    let app = known_as(app, external_url.as_deref());
    let server_result = if let Some(tls) = tls_material {
        if let Some(acme_cfg) = tls.acme {
            match start_acme(acme_cfg, tls.certs, tls.key, daemon_shutdown_rx.clone()).await {
                Ok((acme_handle, acme_tasks)) => {
                    daemon_handles.extend(acme_tasks);
                    eprintln!(
                        "labtether-hub: listening on https://{addr} (PQ TLS 1.3 + ACME, strict_pq={})",
                        tls.strict_pq
                    );
                    for line in first_start::next_steps(&env_get, addr, true, ca_pem.as_deref()) {
                        eprintln!("labtether-hub: {line}");
                    }
                    serve_pq_tls_with_resolver(
                        listener,
                        app,
                        acme_handle.resolver(),
                        tls.strict_pq,
                        stop_signal,
                    )
                    .await
                    .map_err(|err| format!("hub ACME TLS server exited with error: {err}"))
                }
                Err(err) => Err(format!("failed to start ACME TLS manager: {err}")),
            }
        } else if tls.tailscale_tls {
            match start_tailscale_tls(
                state.tailscale().clone(),
                tls.certs,
                tls.key,
                tls.strict_pq,
                daemon_shutdown_rx.clone(),
            )
            .await
            {
                Ok((ts_handle, ts_task, dns_name)) => {
                    daemon_handles.push(ts_task);
                    eprintln!(
                        "labtether-hub: listening on https://{addr} (PQ TLS 1.3 + Tailscale {}, strict_pq={})",
                        dns_name.as_deref().unwrap_or("ts.net"),
                        tls.strict_pq
                    );
                    for line in first_start::next_steps(&env_get, addr, true, ca_pem.as_deref()) {
                        eprintln!("labtether-hub: {line}");
                    }
                    serve_pq_tls_with_resolver(
                        listener,
                        app,
                        ts_handle.resolver(),
                        tls.strict_pq,
                        stop_signal,
                    )
                    .await
                    .map_err(|err| format!("hub Tailscale TLS server exited with error: {err}"))
                }
                Err(err) => Err(format!("failed to start Tailscale TLS manager: {err}")),
            }
        } else {
            eprintln!(
                "labtether-hub: listening on https://{addr} (PQ TLS 1.3, strict_pq={})",
                tls.strict_pq
            );
            for line in first_start::next_steps(&env_get, addr, true, ca_pem.as_deref()) {
                eprintln!("labtether-hub: {line}");
            }
            serve_pq_tls(
                listener,
                app,
                tls.certs,
                tls.key,
                tls.strict_pq,
                stop_signal,
            )
            .await
            .map_err(|err| format!("hub TLS server exited with error: {err}"))
        }
    } else {
        eprintln!("labtether-hub: listening on http://{addr}");
        for line in first_start::next_steps(&env_get, addr, false, None) {
            eprintln!("labtether-hub: {line}");
        }
        // The limit on wrong passwords and tokens counts per client address.
        let app = app.into_make_service_with_connect_info::<SocketAddr>();
        axum::serve(listener, app)
            .with_graceful_shutdown(stop_signal)
            .await
            .map_err(|err| format!("hub server exited with error: {err}"))
    };

    let _ = daemon_shutdown_tx.send(true);
    for handle in daemon_handles {
        let _ = handle.await;
    }
    shutdown_state.release_instance_lock().await;

    if let Err(err) = server_result {
        eprintln!("{err}");
        std::process::exit(1);
    }
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };

    #[cfg(unix)]
    let terminate = async {
        use tokio::signal::unix::{SignalKind, signal};

        match signal(SignalKind::terminate()) {
            Ok(mut stream) => {
                let _ = stream.recv().await;
            }
            Err(err) => {
                eprintln!("labtether-hub: failed to install SIGTERM handler: {err}");
                std::future::pending::<()>().await;
            }
        }
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        () = ctrl_c => {}
        () = terminate => {}
    }
}
