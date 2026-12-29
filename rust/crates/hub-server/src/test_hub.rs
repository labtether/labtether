//! Ephemeral in-process Hub server for real HTTP/TLS/PostgreSQL integration tests.

use std::net::SocketAddr;
use std::sync::Arc;

use data_encoding::BASE64;
use labtether_hub_db::{HubStore, MemoryStore, PostgresStore, SqliteStore};
use labtether_pq_crypto::pq_server_config;
use rustls_pki_types::{CertificateDer, PrivateKeyDer};
use tokio::net::TcpListener;
use tokio::sync::oneshot;
use tokio_rustls::TlsAcceptor;

use crate::data_key::DataKey;
use crate::{AppState, router, tls};

/// Ephemeral in-process Hub server for real HTTP/protocol integration tests with zero mocks.
pub struct TestHub {
    pub addr: SocketAddr,
    pub state: AppState,
    tls: bool,
    shutdown: Option<oneshot::Sender<()>>,
}

impl TestHub {
    pub async fn start(api_token: &str, agent_token: &str) -> Self {
        Self::start_with_store(Arc::new(MemoryStore::new()), api_token, agent_token).await
    }

    pub async fn start_with_store(
        store: Arc<dyn HubStore>,
        api_token: &str,
        agent_token: &str,
    ) -> Self {
        let state = AppState::with_store(store, api_token, agent_token);
        Self::start_with_state(state).await
    }

    pub async fn start_with_postgres(
        pg: Arc<PostgresStore>,
        api_token: &str,
        agent_token: &str,
    ) -> Self {
        let state = AppState::with_postgres(pg, api_token, agent_token, false, false);
        // Every start with the same database needs the same key.
        state.key().set(DataKey::parse(&BASE64.encode(&[7; 32])));
        state
            .hydrate_from_postgres()
            .await
            .expect("hydrate hub state from postgres");
        Self::start_with_state(state).await
    }

    pub async fn start_with_sqlite(
        sqlite: Arc<SqliteStore>,
        api_token: &str,
        agent_token: &str,
    ) -> Self {
        let state = AppState::with_sqlite(sqlite, api_token, agent_token, false, false);
        state.key().set(DataKey::parse(&BASE64.encode(&[7; 32])));
        state
            .hydrate_from_postgres()
            .await
            .expect("hydrate hub state from sqlite");
        Self::start_with_state(state).await
    }

    /// Starts a Hub from state that a test prepared itself.
    pub async fn start_with_state(state: AppState) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind ephemeral loopback port");
        let addr = listener.local_addr().expect("local addr");
        let app = router(state.clone());
        let (tx, rx) = oneshot::channel();
        tokio::spawn(async move {
            let app = app.into_make_service_with_connect_info::<SocketAddr>();
            let _ = axum::serve(listener, app)
                .with_graceful_shutdown(async {
                    let _ = rx.await;
                })
                .await;
        });
        Self {
            addr,
            state,
            tls: false,
            shutdown: Some(tx),
        }
    }

    pub async fn start_pq_tls_with_certs(
        store: Arc<dyn HubStore>,
        api_token: &str,
        agent_token: &str,
        certs: Vec<CertificateDer<'static>>,
        key: PrivateKeyDer<'static>,
        strict_pq: bool,
    ) -> Self {
        let server_config =
            pq_server_config(certs, key, strict_pq).expect("build post-quantum TLS server config");
        let acceptor = TlsAcceptor::from(Arc::new(server_config));
        let state = AppState::with_store_and_tls(store, api_token, agent_token, true, strict_pq);
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind ephemeral loopback port");
        let addr = listener.local_addr().expect("local addr");
        let app = router(state.clone());
        let (tx, rx) = oneshot::channel();
        tokio::spawn(async move {
            tls::serve_pq_tls_with_acceptor(listener, app, acceptor, async {
                let _ = rx.await;
            })
            .await;
        });
        Self {
            addr,
            state,
            tls: true,
            shutdown: Some(tx),
        }
    }

    pub fn base_url(&self) -> String {
        let scheme = if self.tls { "https" } else { "http" };
        format!("{scheme}://{}", self.addr)
    }
}

impl Drop for TestHub {
    fn drop(&mut self) {
        if let Some(tx) = self.shutdown.take() {
            let _ = tx.send(());
        }
    }
}
