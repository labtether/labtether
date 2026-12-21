//! Loopback HTTPS test verifying `HubClient::with_spki_pin` enforces SPKI pin and strict PQ.

use std::sync::Arc;

use labtether_client_core::{ClientError, HubClient};
use labtether_pq_crypto::{pq_server_config, spki_sha256};
use rcgen::{CertificateParams, KeyPair};
use rustls_pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_rustls::TlsAcceptor;

/// Risk: `HubClient::with_spki_pin` must complete strict PQ TLS 1.3 requests when the
/// pin matches and fail closed when the pin differs.
#[tokio::test]
async fn hub_client_with_spki_pin_accepts_match_and_rejects_mismatch() {
    let key = KeyPair::generate().expect("key pair");
    let params = CertificateParams::new(vec!["127.0.0.1".to_owned(), "localhost".to_owned()])
        .expect("cert params");
    let cert = params.self_signed(&key).expect("self-signed cert");
    let leaf_pin = spki_sha256(cert.der().as_ref()).expect("spki sha256");

    let server_config = pq_server_config(
        vec![cert.der().clone()],
        PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key.serialize_der())),
        true,
    )
    .expect("server config");
    let acceptor = TlsAcceptor::from(Arc::new(server_config));
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");

    let server_task = tokio::spawn(async move {
        for _ in 0..2 {
            let Ok((tcp, _)) = listener.accept().await else {
                break;
            };
            if let Ok(mut tls) = acceptor.accept(tcp).await {
                let mut req = [0u8; 1024];
                let _ = tls.read(&mut req).await;
                let body = r#"{"status":"ok","version":"3.0.0"}"#;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = tls.write_all(resp.as_bytes()).await;
                let _ = tls.flush().await;
            }
        }
    });

    let base_url = format!("https://127.0.0.1:{}", addr.port());
    let pinned = HubClient::with_spki_pin(&base_url, None, leaf_pin, true).expect("pinned client");
    let health = pinned.health().await.expect("pinned health request");
    assert_eq!(health.status, "ok");
    assert_eq!(health.version, "3.0.0");

    let wrong = HubClient::with_spki_pin(&base_url, None, [0x99; 32], true).expect("wrong client");
    assert!(matches!(
        wrong.health().await,
        Err(ClientError::Transport(_))
    ));

    let _ = server_task.await;
}
