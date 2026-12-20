//! Thin entry point for the LabTether Rust hub server.

use std::net::SocketAddr;
use std::sync::Arc;

use labtether_hub_db::PostgresStore;
use labtether_hub_server::{AppState, router};
use tokio::net::TcpListener;

#[tokio::main]
async fn main() {
    let listen =
        std::env::var("LABTETHER_LISTEN_ADDR").unwrap_or_else(|_| "127.0.0.1:8080".to_owned());
    let addr: SocketAddr = listen.parse().unwrap_or_else(|err| {
        eprintln!("invalid LABTETHER_LISTEN_ADDR '{listen}': {err}");
        std::process::exit(2);
    });
    let api_token = std::env::var("LABTETHER_API_TOKEN").unwrap_or_default();
    let agent_token = std::env::var("LABTETHER_AGENT_TOKEN").unwrap_or_default();

    let database_url = std::env::var("DATABASE_URL")
        .ok()
        .map(|v| v.trim().to_owned())
        .filter(|v| !v.is_empty());

    let state = match database_url {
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

    eprintln!("labtether-hub: listening on {addr}");
    let app = router(state);
    if let Err(err) = axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await
    {
        eprintln!("hub server exited with error: {err}");
        std::process::exit(1);
    }
}

async fn shutdown_signal() {
    let _ = tokio::signal::ctrl_c().await;
}
