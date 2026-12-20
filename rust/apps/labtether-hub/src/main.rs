//! Thin entry point for the LabTether Rust hub server.

use std::net::SocketAddr;
use std::sync::{Arc, RwLock};

use labtether_hub_core::alerting::AlertingEngine;
use labtether_hub_core::automation::{CommandPolicy, JobQueue, ScheduleManager};
use labtether_hub_core::groups::GroupManager;
use labtether_hub_db::cli_migrate::{parse_db_cli_command, run_db_cli_command};
use labtether_hub_db::{HubStore, MemoryStore, PostgresStore};
use labtether_hub_server::daemons::alert_evaluator::{AlertEvaluatorConfig, AlertEvaluatorDaemon};
use labtether_hub_server::daemons::scheduler::{SchedulerConfig, SchedulerDaemon};
use labtether_hub_server::{
    AppState, parse_healthcheck_args, router, run_healthcheck, serve_pq_tls,
};
use labtether_pq_crypto::{load_pem_certs, load_pem_private_key};
use tokio::net::TcpListener;
use tokio::sync::{RwLock as AsyncRwLock, watch};

struct TlsConfigPaths {
    cert_path: String,
    key_path: String,
    strict_pq: bool,
}

fn non_empty_env(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

fn parse_bool_env(name: &str, default: bool) -> Result<bool, String> {
    let Some(raw) = non_empty_env(name) else {
        return Ok(default);
    };
    match raw.to_ascii_lowercase().as_str() {
        "1" | "true" => Ok(true),
        "0" | "false" => Ok(false),
        _ => Err(format!(
            "invalid {name} value '{raw}': expected true, false, 1, or 0"
        )),
    }
}

fn tls_paths_from_env() -> Result<Option<TlsConfigPaths>, String> {
    match (
        non_empty_env("LABTETHER_TLS_CERT"),
        non_empty_env("LABTETHER_TLS_KEY"),
    ) {
        (Some(cert_path), Some(key_path)) => {
            let strict_pq = parse_bool_env("LABTETHER_TLS_STRICT_PQ", true)?;
            Ok(Some(TlsConfigPaths {
                cert_path,
                key_path,
                strict_pq,
            }))
        }
        (Some(_), None) | (None, Some(_)) => Err(
            "LABTETHER_TLS_CERT and LABTETHER_TLS_KEY must both be set when enabling TLS"
                .to_owned(),
        ),
        (None, None) => Ok(None),
    }
}

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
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
            let Some(url) = non_empty_env("DATABASE_URL") else {
                eprintln!("labtether-hub: DATABASE_URL is required for database commands");
                std::process::exit(2);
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

    let listen =
        std::env::var("LABTETHER_LISTEN_ADDR").unwrap_or_else(|_| "127.0.0.1:8080".to_owned());
    let addr: SocketAddr = listen.parse().unwrap_or_else(|err| {
        eprintln!("invalid LABTETHER_LISTEN_ADDR '{listen}': {err}");
        std::process::exit(2);
    });
    let tls_paths = tls_paths_from_env().unwrap_or_else(|err| {
        eprintln!("labtether-hub: {err}");
        std::process::exit(2);
    });
    let tls_material = tls_paths.map(|paths| {
        let cert_pem = std::fs::read(&paths.cert_path).unwrap_or_else(|err| {
            eprintln!(
                "labtether-hub: failed to read LABTETHER_TLS_CERT '{}': {err}",
                paths.cert_path
            );
            std::process::exit(1);
        });
        let key_pem = std::fs::read(&paths.key_path).unwrap_or_else(|err| {
            eprintln!(
                "labtether-hub: failed to read LABTETHER_TLS_KEY '{}': {err}",
                paths.key_path
            );
            std::process::exit(1);
        });
        let certs = load_pem_certs(&cert_pem).unwrap_or_else(|err| {
            eprintln!(
                "labtether-hub: invalid LABTETHER_TLS_CERT '{}': {err}",
                paths.cert_path
            );
            std::process::exit(1);
        });
        let key = load_pem_private_key(&key_pem).unwrap_or_else(|err| {
            eprintln!(
                "labtether-hub: invalid LABTETHER_TLS_KEY '{}': {err}",
                paths.key_path
            );
            std::process::exit(1);
        });
        (certs, key, paths.strict_pq)
    });

    let api_token = std::env::var("LABTETHER_API_TOKEN").unwrap_or_default();
    let agent_token = std::env::var("LABTETHER_AGENT_TOKEN").unwrap_or_default();
    let (tls_enabled, strict_pq) = match &tls_material {
        Some((_, _, strict_pq)) => (true, *strict_pq),
        None => (false, false),
    };

    let store: Arc<dyn HubStore> = match non_empty_env("DATABASE_URL") {
        Some(url) => match PostgresStore::connect_and_migrate(&url).await {
            Ok(pg) => {
                eprintln!("labtether-hub: store backend = postgres (migrations applied)");
                Arc::new(pg)
            }
            Err(err) => {
                eprintln!("labtether-hub: failed to initialize postgres store: {err}");
                std::process::exit(1);
            }
        },
        None => {
            eprintln!("labtether-hub: store backend = in-memory (DATABASE_URL not set)");
            Arc::new(MemoryStore::new())
        }
    };
    let state =
        AppState::with_store_and_tls(store, &api_token, &agent_token, tls_enabled, strict_pq);

    let listener = TcpListener::bind(addr).await.unwrap_or_else(|err| {
        eprintln!("failed to bind {addr}: {err}");
        std::process::exit(1);
    });

    let (daemon_shutdown_tx, daemon_shutdown_rx) = watch::channel(false);
    let mut daemon_handles = Vec::new();
    let alert_daemon = AlertEvaluatorDaemon::new(
        AlertEvaluatorConfig::default(),
        Arc::clone(state.store()),
        Arc::new(RwLock::new(AlertingEngine::new())),
        Arc::new(RwLock::new(GroupManager::new())),
        state.events().clone(),
    );
    daemon_handles.push(alert_daemon.spawn(daemon_shutdown_rx.clone()));
    if let Ok(scheduler) = SchedulerDaemon::from_config(
        SchedulerConfig::default(),
        Arc::new(AsyncRwLock::new(ScheduleManager::new(
            CommandPolicy::default(),
        ))),
        Arc::new(AsyncRwLock::new(JobQueue::default())),
    ) {
        daemon_handles.push(scheduler.spawn(daemon_shutdown_rx));
    }

    let app = router(state);
    let server_result = if let Some((certs, key, strict_pq)) = tls_material {
        eprintln!("labtether-hub: listening on https://{addr} (PQ TLS 1.3, strict_pq={strict_pq})");
        serve_pq_tls(listener, app, certs, key, strict_pq, shutdown_signal())
            .await
            .map_err(|err| format!("hub TLS server exited with error: {err}"))
    } else {
        eprintln!("labtether-hub: listening on http://{addr}");
        axum::serve(listener, app)
            .with_graceful_shutdown(shutdown_signal())
            .await
            .map_err(|err| format!("hub server exited with error: {err}"))
    };

    let _ = daemon_shutdown_tx.send(true);
    for handle in daemon_handles {
        let _ = handle.await;
    }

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
