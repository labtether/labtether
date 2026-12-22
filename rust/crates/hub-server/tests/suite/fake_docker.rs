//! A small Docker API on a loopback port, with or without client certificates.

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use hyper::body::Incoming;
use hyper::server::conn::http1;
use hyper_util::rt::TokioIo;
use hyper_util::service::TowerToHyperService;
use labtether_pq_crypto::pq_crypto_provider;
use rustls::ServerConfig;
use rustls::server::WebPkiClientVerifier;
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpListener;
use tokio::task::{JoinHandle, JoinSet};
use tokio_rustls::TlsAcceptor;

use crate::pki::shared_test_pki;

pub const PLEX: &str = "aaaaaaaaaaaa";
/// Docker fails to stop this one.
pub const STUCK: &str = "bbbbbbbbbbbb";

type States = Arc<Mutex<Vec<(&'static str, &'static str, &'static str)>>>;

pub struct FakeDocker {
    pub addr: SocketAddr,
    server: JoinHandle<()>,
}

impl FakeDocker {
    pub async fn start(client_certificates: bool) -> Self {
        Self::serving(docker_routes(), client_certificates).await
    }

    pub async fn serving(routes: Router, client_certificates: bool) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("address");
        let tls = client_certificates.then(|| acceptor(true));
        let server = tokio::spawn(serve(listener, routes, tls));
        Self { addr, server }
    }

    pub fn address(&self) -> String {
        format!("tcp://{}", self.addr)
    }

    /// Closes the port and every open connection.
    pub async fn go_down(self) {
        self.server.abort();
        let _ = self.server.await;
    }
}

/// The Docker API itself, which Portainer passes on too.
pub fn docker_routes() -> Router {
    let states: States = Arc::new(Mutex::new(vec![
        (PLEX, "plex", "running"),
        (STUCK, "stuck", "running"),
    ]));
    Router::new()
        .route(
            "/version",
            get(|| async { Json(json!({"Version": "29.0.0", "ApiVersion": "1.52"})) }),
        )
        .route("/containers/json", get(list))
        .route("/containers/{id}/{action}", post(act))
        .with_state(states)
}

async fn list(State(states): State<States>) -> Json<Value> {
    let states = states.lock().expect("states");
    let all = states.iter().map(|(id, name, state)| {
        json!({"Id": id, "Names": [format!("/{name}")], "Image": "demo:1", "State": state,
            "Status": state, "Created": 1_700_000_000, "Ports": [], "Labels": {}})
    });
    Json(Value::Array(all.collect()))
}

async fn act(
    State(states): State<States>,
    Path((id, action)): Path<(String, String)>,
) -> (StatusCode, Json<Value>) {
    let mut states = states.lock().expect("states");
    let Some(item) = states.iter_mut().find(|item| item.0 == id) else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({"message": "No such container"})),
        );
    };
    if item.0 == STUCK {
        let message = json!({"message": "cannot stop container: permission denied"});
        return (StatusCode::INTERNAL_SERVER_ERROR, Json(message));
    }
    let next = if action == "stop" {
        "exited"
    } else {
        "running"
    };
    if item.2 == next && action != "restart" {
        return (StatusCode::NOT_MODIFIED, Json(Value::Null));
    }
    item.2 = next;
    (StatusCode::OK, Json(Value::Null))
}

pub fn acceptor(client_certificates: bool) -> TlsAcceptor {
    let pki = shared_test_pki();
    let provider = pq_crypto_provider();
    let config = ServerConfig::builder_with_provider(Arc::clone(&provider))
        .with_protocol_versions(&[&rustls::version::TLS13])
        .expect("TLS 1.3");
    let config = if client_certificates {
        let roots = Arc::new(pki.roots());
        let verifier = WebPkiClientVerifier::builder_with_provider(roots, provider);
        config.with_client_cert_verifier(verifier.build().expect("client verifier"))
    } else {
        config.with_no_client_auth()
    };
    let config = config
        .with_single_cert(pki.server_certs(), pki.server_key())
        .expect("server certificate");
    TlsAcceptor::from(Arc::new(config))
}

pub async fn serve(listener: TcpListener, app: Router, tls: Option<TlsAcceptor>) {
    let mut open = JoinSet::new();
    while let Ok((stream, _)) = listener.accept().await {
        let (app, tls) = (app.clone(), tls.clone());
        open.spawn(async move {
            match tls {
                None => answer(stream, app).await,
                Some(tls) => {
                    if let Ok(stream) = tls.accept(stream).await {
                        answer(stream, app).await;
                    }
                }
            }
        });
    }
}

async fn answer(stream: impl AsyncRead + AsyncWrite + Unpin + Send + 'static, app: Router) {
    let service = TowerToHyperService::new(app.into_service::<Incoming>());
    let _ = http1::Builder::new()
        .serve_connection(TokioIo::new(stream), service)
        .await;
}
