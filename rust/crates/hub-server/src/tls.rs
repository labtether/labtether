//! Post-quantum TLS 1.3 (`X25519MLKEM768`) HTTPS server runner for the LabTether Hub.

use std::pin::pin;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::extract::ConnectInfo;
use hyper::Request;
use hyper::body::Incoming;
use hyper::server::conn::http1;
use hyper::service::{Service, service_fn};
use hyper_util::rt::{TokioIo, TokioTimer};
use hyper_util::service::TowerToHyperService;
use labtether_pq_crypto::{pq_server_config, pq_server_config_with_resolver};
use rustls::server::ResolvesServerCert;
use rustls_pki_types::{CertificateDer, PrivateKeyDer};
use tokio::net::TcpListener;
use tokio::sync::{Semaphore, watch};
use tokio_rustls::TlsAcceptor;

use crate::browser::OverTls;

/// Default maximum concurrent TLS connections accepted by the Hub.
pub const DEFAULT_MAX_CONCURRENT_CONNECTIONS: usize = 1024;
/// Default timeout for reading HTTP/1 request headers after TLS handshake.
pub const DEFAULT_HEADER_READ_TIMEOUT: Duration = Duration::from_secs(10);
/// Default maximum number of HTTP/1 headers accepted per request.
pub const DEFAULT_MAX_HEADERS: usize = 100;
/// Default maximum HTTP/1 read buffer size per connection (64 KiB).
pub const DEFAULT_MAX_BUF_SIZE: usize = 64 * 1024;
/// Initial accept-error backoff delay.
pub const ACCEPT_BACKOFF_INITIAL: Duration = Duration::from_millis(100);
/// Maximum accept-error backoff delay.
pub const ACCEPT_BACKOFF_MAX: Duration = Duration::from_secs(1);

/// Connection and HTTP/1 parser hardening limits for [`serve_pq_tls_with_limits`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TlsServeLimits {
    pub max_connections: usize,
    pub header_read_timeout: Duration,
    pub max_headers: usize,
    pub max_buf_size: usize,
}

impl Default for TlsServeLimits {
    fn default() -> Self {
        Self {
            max_connections: DEFAULT_MAX_CONCURRENT_CONNECTIONS,
            header_read_timeout: DEFAULT_HEADER_READ_TIMEOUT,
            max_headers: DEFAULT_MAX_HEADERS,
            max_buf_size: DEFAULT_MAX_BUF_SIZE,
        }
    }
}

/// Computes the next bounded accept backoff duration (`100ms -> 1s`).
pub fn next_accept_backoff(current: Duration) -> Duration {
    current.saturating_mul(2).min(ACCEPT_BACKOFF_MAX)
}

/// Serves an Axum [`Router`] over post-quantum TLS 1.3 (`X25519MLKEM768`) with default limits.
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
    serve_pq_tls_with_limits(
        listener,
        app,
        certs,
        key,
        strict_pq,
        TlsServeLimits::default(),
        shutdown,
    )
    .await
}

/// Serves an Axum [`Router`] over post-quantum TLS 1.3 with explicit connection and HTTP/1 limits.
pub async fn serve_pq_tls_with_limits<F>(
    listener: TcpListener,
    app: Router,
    certs: Vec<CertificateDer<'static>>,
    key: PrivateKeyDer<'static>,
    strict_pq: bool,
    limits: TlsServeLimits,
    shutdown: F,
) -> Result<(), String>
where
    F: Future<Output = ()> + Send + 'static,
{
    let server_config = pq_server_config(certs, key, strict_pq)
        .map_err(|err| format!("failed to build post-quantum TLS server config: {err}"))?;
    let acceptor = TlsAcceptor::from(Arc::new(server_config));
    serve_pq_tls_with_acceptor_and_limits(listener, app, acceptor, limits, shutdown).await;
    Ok(())
}

/// Serves an Axum [`Router`] over post-quantum TLS 1.3 with a dynamic certificate resolver
/// (used for zero-downtime ACME certificate issuance and renewal).
pub async fn serve_pq_tls_with_resolver<F>(
    listener: TcpListener,
    app: Router,
    resolver: Arc<dyn ResolvesServerCert>,
    strict_pq: bool,
    shutdown: F,
) -> Result<(), String>
where
    F: Future<Output = ()> + Send + 'static,
{
    serve_pq_tls_with_resolver_and_limits(
        listener,
        app,
        resolver,
        strict_pq,
        TlsServeLimits::default(),
        shutdown,
    )
    .await
}

/// Serves an Axum [`Router`] over post-quantum TLS 1.3 with a dynamic certificate resolver
/// and explicit connection/HTTP limits.
pub async fn serve_pq_tls_with_resolver_and_limits<F>(
    listener: TcpListener,
    app: Router,
    resolver: Arc<dyn ResolvesServerCert>,
    strict_pq: bool,
    limits: TlsServeLimits,
    shutdown: F,
) -> Result<(), String>
where
    F: Future<Output = ()> + Send + 'static,
{
    let server_config = pq_server_config_with_resolver(resolver, strict_pq)
        .map_err(|err| format!("failed to build post-quantum TLS server config: {err}"))?;
    let acceptor = TlsAcceptor::from(Arc::new(server_config));
    serve_pq_tls_with_acceptor_and_limits(listener, app, acceptor, limits, shutdown).await;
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
    serve_pq_tls_with_acceptor_and_limits(
        listener,
        app,
        acceptor,
        TlsServeLimits::default(),
        shutdown,
    )
    .await;
}

pub(crate) async fn serve_pq_tls_with_acceptor_and_limits<F>(
    listener: TcpListener,
    app: Router,
    acceptor: TlsAcceptor,
    limits: TlsServeLimits,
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

    let conn_semaphore = Arc::new(Semaphore::new(limits.max_connections.max(1)));
    let (close_tx, close_rx) = watch::channel(());
    let mut accept_shutdown = shutdown_rx.clone();
    let mut accept_backoff = ACCEPT_BACKOFF_INITIAL;

    loop {
        let permit = tokio::select! {
            biased;
            _ = wait_for_shutdown(&mut accept_shutdown) => break,
            res = Arc::clone(&conn_semaphore).acquire_owned() => match res {
                Ok(permit) => permit,
                Err(_) => break,
            },
        };

        let accepted = tokio::select! {
            biased;
            _ = wait_for_shutdown(&mut accept_shutdown) => break,
            res = listener.accept() => res,
        };

        let (tcp_stream, peer) = match accepted {
            Ok(pair) => {
                accept_backoff = ACCEPT_BACKOFF_INITIAL;
                pair
            }
            Err(_) => {
                drop(permit);
                tokio::select! {
                    biased;
                    _ = wait_for_shutdown(&mut accept_shutdown) => break,
                    _ = tokio::time::sleep(accept_backoff) => {}
                }
                accept_backoff = next_accept_backoff(accept_backoff);
                continue;
            }
        };

        let _ = tcp_stream.set_nodelay(true);
        let acceptor = acceptor.clone();
        let routes = TowerToHyperService::new(app.clone().into_service::<Incoming>());
        let service = service_fn(move |mut request: Request<Incoming>| {
            request.extensions_mut().insert(ConnectInfo(peer));
            request.extensions_mut().insert(OverTls);
            routes.call(request)
        });
        let mut conn_shutdown = shutdown_rx.clone();
        let conn_guard = close_rx.clone();

        tokio::spawn(async move {
            let _guard = conn_guard;
            let _permit = permit;
            let tls_stream = tokio::select! {
                biased;
                _ = wait_for_shutdown(&mut conn_shutdown) => return,
                res = acceptor.accept(tcp_stream) => match res {
                    Ok(stream) => stream,
                    Err(_) => return,
                },
            };

            let io = TokioIo::new(tls_stream);
            let mut http_builder = http1::Builder::new();
            http_builder
                .timer(TokioTimer::new())
                .header_read_timeout(limits.header_read_timeout)
                .max_headers(limits.max_headers)
                .max_buf_size(limits.max_buf_size);

            let mut conn = pin!(http_builder.serve_connection(io, service).with_upgrades());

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

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::{
        ACCEPT_BACKOFF_INITIAL, ACCEPT_BACKOFF_MAX, DEFAULT_HEADER_READ_TIMEOUT,
        DEFAULT_MAX_BUF_SIZE, DEFAULT_MAX_CONCURRENT_CONNECTIONS, DEFAULT_MAX_HEADERS,
        TlsServeLimits, next_accept_backoff,
    };

    /// Risk: unbounded accept retries or missing HTTP/1 parser limits expose the TLS listener
    /// to slowloris header attacks and FD-exhaustion spin loops.
    #[test]
    fn tls_limits_and_accept_backoff_are_bounded() {
        let limits = TlsServeLimits::default();
        assert_eq!(limits.max_connections, DEFAULT_MAX_CONCURRENT_CONNECTIONS);
        assert_eq!(limits.header_read_timeout, DEFAULT_HEADER_READ_TIMEOUT);
        assert_eq!(limits.max_headers, DEFAULT_MAX_HEADERS);
        assert_eq!(limits.max_buf_size, DEFAULT_MAX_BUF_SIZE);

        let mut backoff = ACCEPT_BACKOFF_INITIAL;
        assert_eq!(backoff, Duration::from_millis(100));
        backoff = next_accept_backoff(backoff);
        assert_eq!(backoff, Duration::from_millis(200));
        backoff = next_accept_backoff(backoff);
        assert_eq!(backoff, Duration::from_millis(400));
        backoff = next_accept_backoff(backoff);
        assert_eq!(backoff, Duration::from_millis(800));
        backoff = next_accept_backoff(backoff);
        assert_eq!(backoff, ACCEPT_BACKOFF_MAX);
        backoff = next_accept_backoff(backoff);
        assert_eq!(backoff, ACCEPT_BACKOFF_MAX);
    }
}
