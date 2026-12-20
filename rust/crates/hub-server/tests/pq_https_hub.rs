//! Real post-quantum HTTPS (`X25519MLKEM768`) integration test against an in-process Hub.

use std::sync::Arc;

use labtether_client_core::{AlertAckResponse, ClientError, HubClient};
use labtether_hub_db::MemoryStore;
use labtether_hub_server::TestHub;
use labtether_pq_crypto::{
    is_post_quantum_kx, load_pem_certs, load_pem_private_key, pq_client_config,
    root_cert_store_from_pem,
};
use labtether_protocol::HeartbeatData;
use rcgen::{BasicConstraints, CertificateParams, CertifiedIssuer, IsCa, KeyPair};
use rustls::crypto::aws_lc_rs;
use rustls::{ClientConfig, NamedGroup, ProtocolVersion, RootCertStore};
use rustls_pki_types::{CertificateDer, PrivateKeyDer, ServerName};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;

struct TestPki {
    roots: RootCertStore,
    server_certs: Vec<CertificateDer<'static>>,
    server_key: PrivateKeyDer<'static>,
}

fn generate_test_pki() -> TestPki {
    let mut ca_params = CertificateParams::new(Vec::<String>::new()).expect("CA cert params");
    ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    let ca_key = KeyPair::generate().expect("CA key pair");
    let ca = CertifiedIssuer::self_signed(ca_params, ca_key).expect("self-signed CA");

    let server_key = KeyPair::generate().expect("server key pair");
    let server_params =
        CertificateParams::new(vec!["localhost".to_owned(), "127.0.0.1".to_owned()])
            .expect("server cert params");
    let server_cert = server_params
        .signed_by(&server_key, &ca)
        .expect("signed server cert");

    let roots = root_cert_store_from_pem(ca.pem().as_bytes()).expect("parse CA PEM");
    let server_certs = load_pem_certs(server_cert.pem().as_bytes()).expect("parse server cert PEM");
    let server_key = load_pem_private_key(server_key.serialize_pem().as_bytes())
        .expect("parse server private key PEM");

    TestPki {
        roots,
        server_certs,
        server_key,
    }
}

fn sample_heartbeat(asset_id: &str, name: &str, status: &str) -> HeartbeatData {
    HeartbeatData {
        asset_id: asset_id.to_owned(),
        r#type: "server".to_owned(),
        name: name.to_owned(),
        source: "agent".to_owned(),
        status: status.to_owned(),
        platform: "linux".to_owned(),
        capabilities: vec!["terminal".to_owned(), "files".to_owned()],
        ..HeartbeatData::default()
    }
}

/// Risk: the live HTTPS Hub server could fail to negotiate `X25519MLKEM768`, misroute
/// Axum API endpoints over Hyper HTTP/1, admit bad bearer tokens, or accept classical-only
/// TLS 1.3 handshakes when strict post-quantum mode is enabled.
#[tokio::test]
async fn strict_pq_https_hub_round_trip_auth_and_downgrade_rejection() {
    let pki = generate_test_pki();
    let hub = TestHub::start_pq_tls_with_certs(
        Arc::new(MemoryStore::new()),
        "api-token-pq",
        "agent-token-pq",
        pki.server_certs,
        pki.server_key,
        true,
    )
    .await;
    assert!(hub.base_url().starts_with("https://127.0.0.1:"));

    // Verify a direct TLS handshake against the live Hub negotiates TLS 1.3 + X25519MLKEM768.
    let pq_tls = pq_client_config(pki.roots.clone(), true).expect("strict PQ client config");
    let pq_connector = TlsConnector::from(Arc::new(pq_tls));
    let tcp = TcpStream::connect(hub.addr)
        .await
        .expect("connect to PQ HTTPS Hub");
    let server_name = ServerName::try_from("localhost").expect("valid server name");
    let tls_stream = pq_connector
        .connect(server_name, tcp)
        .await
        .expect("PQ TLS handshake against live Hub");
    let (_, conn) = tls_stream.get_ref();
    assert_eq!(conn.protocol_version(), Some(ProtocolVersion::TLSv1_3));
    let kx = conn
        .negotiated_key_exchange_group()
        .expect("negotiated key exchange group")
        .name();
    assert_eq!(kx, NamedGroup::X25519MLKEM768);
    assert!(is_post_quantum_kx(kx));
    drop(tls_stream);

    // Exercise the full Hub API over strict post-quantum HTTPS.
    let client = HubClient::with_root_certs(
        &hub.base_url(),
        Some("api-token-pq".to_owned()),
        pki.roots.clone(),
        true,
    )
    .expect("strict PQ HubClient");

    let health = client.health().await.expect("HTTPS healthz");
    assert_eq!(health.status, "ok");

    let online_ack = client
        .post_heartbeat(
            "agent-token-pq",
            &sample_heartbeat("node-pve01", "pve01", "online"),
        )
        .await
        .expect("online heartbeat over PQ HTTPS");
    assert!(online_ack.accepted);
    assert_eq!(online_ack.asset_id, "node-pve01");

    let degraded_ack = client
        .post_heartbeat(
            "agent-token-pq",
            &sample_heartbeat("node-nas01", "nas01", "degraded"),
        )
        .await
        .expect("degraded heartbeat over PQ HTTPS");
    assert!(degraded_ack.accepted);
    assert_eq!(degraded_ack.status, "degraded");

    let nodes = client.list_nodes().await.expect("list nodes over PQ HTTPS");
    assert_eq!(nodes.len(), 2);

    let alerts = client
        .list_alerts()
        .await
        .expect("list alerts over PQ HTTPS");
    assert_eq!(alerts.len(), 1);
    assert_eq!(alerts[0].asset_id, "node-nas01");
    assert!(alerts[0].active);
    assert!(!alerts[0].acknowledged);

    let ack_resp = client
        .ack_alert("node-nas01")
        .await
        .expect("ack alert over PQ HTTPS");
    assert_eq!(
        ack_resp,
        AlertAckResponse {
            asset_id: "node-nas01".to_owned(),
            acknowledged: true,
        }
    );

    let acked_alerts = client
        .list_alerts()
        .await
        .expect("list alerts after ack over PQ HTTPS");
    assert_eq!(acked_alerts.len(), 1);
    assert!(acked_alerts[0].acknowledged);

    // Wrong API token must be rejected with Unauthorized over PQ HTTPS.
    let bad_token_client = HubClient::with_root_certs(
        &hub.base_url(),
        Some("wrong-api-token".to_owned()),
        pki.roots.clone(),
        true,
    )
    .expect("wrong-token PQ HubClient");
    assert!(matches!(
        bad_token_client.list_nodes().await,
        Err(ClientError::Unauthorized)
    ));
    assert!(matches!(
        bad_token_client.list_alerts().await,
        Err(ClientError::Unauthorized)
    ));
    assert!(matches!(
        bad_token_client.ack_alert("node-nas01").await,
        Err(ClientError::Unauthorized)
    ));

    // A classical-only TLS 1.3 (X25519) client must fail the handshake against strict PQ Hub.
    let mut classical_provider = aws_lc_rs::default_provider();
    classical_provider.kx_groups = vec![aws_lc_rs::kx_group::X25519];
    let classical_tls = ClientConfig::builder_with_provider(Arc::new(classical_provider))
        .with_protocol_versions(&[&rustls::version::TLS13])
        .expect("classical TLS 1.3 client config")
        .with_root_certificates(pki.roots)
        .with_no_client_auth();
    let classical_connector = TlsConnector::from(Arc::new(classical_tls));
    let classical_tcp = TcpStream::connect(hub.addr)
        .await
        .expect("connect TCP to strict PQ Hub");
    let classical_server_name = ServerName::try_from("localhost").expect("valid server name");
    assert!(
        classical_connector
            .connect(classical_server_name, classical_tcp)
            .await
            .is_err(),
        "classical-only TLS 1.3 client must fail handshake against strict PQ HTTPS Hub"
    );
}
