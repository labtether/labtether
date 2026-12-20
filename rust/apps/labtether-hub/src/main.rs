//! Thin entry point for the LabTether Rust hub server.

use std::net::SocketAddr;
use std::sync::Arc;

use labtether_hub_db::PostgresStore;
use labtether_hub_server::{AppState, router, serve_pq_tls};
use labtether_pq_crypto::{load_pem_certs, load_pem_private_key};
use tokio::net::TcpListener;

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

    let state = match non_empty_env("DATABASE_URL") {
        Some(url) => match PostgresStore::connect_and_migrate(&url).await {
            Ok(pg) => {
                eprintln!("labtether-hub: store backend = postgres (migrations applied)");
                AppState::with_store(Arc::new(pg), &api_token, &agent_token)
            }
            Err(err) => {
                eprintln!("labtether-hub: failed to initialize postgres store: {err}");
                std::process::exit(1);
            }
        },
        None => {
            eprintln!("labtether-hub: store backend = in-memory (DATABASE_URL not set)");
            AppState::with_tokens(&api_token, &agent_token)
        }
    };

    let listener = TcpListener::bind(addr).await.unwrap_or_else(|err| {
        eprintln!("failed to bind {addr}: {err}");
        std::process::exit(1);
    });

    let app = router(state);
    if let Some((certs, key, strict_pq)) = tls_material {
        eprintln!("labtether-hub: listening on https://{addr} (PQ TLS 1.3, strict_pq={strict_pq})");
        if let Err(err) =
            serve_pq_tls(listener, app, certs, key, strict_pq, shutdown_signal()).await
        {
            eprintln!("hub TLS server exited with error: {err}");
            std::process::exit(1);
        }
    } else {
        eprintln!("labtether-hub: listening on http://{addr}");
        if let Err(err) = axum::serve(listener, app)
            .with_graceful_shutdown(shutdown_signal())
            .await
        {
            eprintln!("hub server exited with error: {err}");
            std::process::exit(1);
        }
    }
}

async fn shutdown_signal() {
    let _ = tokio::signal::ctrl_c().await;
}
