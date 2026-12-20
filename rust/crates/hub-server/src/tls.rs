//! Post-quantum TLS 1.3 (`X25519MLKEM768`) HTTPS server runner for the LabTether Hub.

use std::pin::pin;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use hyper::body::Incoming;
use hyper::server::conn::http1;
use hyper_util::rt::TokioIo;
use hyper_util::service::TowerToHyperService;
use labtether_pq_crypto::pq_server_config;
use rustls_pki_types::{CertificateDer, PrivateKeyDer};
use tokio::net::TcpListener;
use tokio::sync::watch;
use tokio_rustls::TlsAcceptor;

/// Serves an Axum [`Router`] over post-quantum TLS 1.3 (`X25519MLKEM768`).
///
/// When `strict_pq` is `true`, only hybrid `X25519MLKEM768` key exchange is accepted and
/// classical-only clients fail the TLS handshake. When `shutdown` resolves, the server
/// stops accepting new connections, signals active HTTP/1 connections to finish their
/// current requests, and waits for in-flight tasks to exit.
pub async fn serve_pq_tls<F>(
    listener: TcpListener,
    app: Router,
    certs: Vec<CertificateDer<'static>>,
    key: PrivateKeyDer<'static>,
    strict_pq: bool,
    shutdown: F,
) -> Result<(), String>
where
    F: Future<Output = ()> + Send + 'static,
{
    let server_config = pq_server_config(certs, key, strict_pq)
        .map_err(|err| format!("failed to build post-quantum TLS server config: {err}"))?;
    let acceptor = TlsAcceptor::from(Arc::new(server_config));
    serve_pq_tls_with_acceptor(listener, app, acceptor, shutdown).await;
    Ok(())
}

pub(crate) async fn serve_pq_tls_with_acceptor<F>(
    listener: TcpListener,
    app: Router,
    acceptor: TlsAcceptor,
    shutdown: F,
) where
    F: Future<Output = ()> + Send + 'static,
{
    let app = app.with_state(());
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    tokio::spawn(async move {
        shutdown.await;
        let _ = shutdown_tx.send(true);
    });

    let (close_tx, close_rx) = watch::channel(());
    let mut accept_shutdown = shutdown_rx.clone();

    loop {
        let accepted = tokio::select! {
            biased;
            _ = wait_for_shutdown(&mut accept_shutdown) => break,
            res = listener.accept() => res,
        };

        let (tcp_stream, _peer_addr) = match accepted {
            Ok(pair) => pair,
            Err(_) => {
                tokio::time::sleep(Duration::from_millis(50)).await;
                continue;
            }
        };

        let acceptor = acceptor.clone();
        let service = TowerToHyperService::new(app.clone().into_service::<Incoming>());
        let mut conn_shutdown = shutdown_rx.clone();
        let conn_guard = close_rx.clone();

        tokio::spawn(async move {
            let _guard = conn_guard;
            let tls_stream = tokio::select! {
                biased;
                _ = wait_for_shutdown(&mut conn_shutdown) => return,
                res = acceptor.accept(tcp_stream) => match res {
                    Ok(stream) => stream,
                    Err(_) => return,
                },
            };

            let io = TokioIo::new(tls_stream);
            let mut conn = pin!(
                http1::Builder::new()
                    .serve_connection(io, service)
                    .with_upgrades()
            );

            tokio::select! {
                _ = conn.as_mut() => {}
                _ = wait_for_shutdown(&mut conn_shutdown) => {
                    conn.as_mut().graceful_shutdown();
                    let _ = conn.as_mut().await;
                }
            }
        });
    }

    drop(close_rx);
    drop(listener);
    close_tx.closed().await;
}

async fn wait_for_shutdown(rx: &mut watch::Receiver<bool>) {
    if *rx.borrow() {
        return;
    }
    while rx.changed().await.is_ok() {
        if *rx.borrow() {
            return;
        }
    }
}
