//! Integration tests for SPKI SHA-256 pinning over post-quantum TLS 1.3 (`X25519MLKEM768`).

use std::sync::Arc;

use labtether_pq_crypto::{
    PqError, ServerIdentity, extract_spki_der, pq_client_config_with_spki_pin, pq_server_config,
    pq_server_config_with_identity, spki_sha256,
};
use rcgen::{BasicConstraints, CertificateParams, CertifiedIssuer, IsCa, KeyPair};
use rustls::crypto::aws_lc_rs;
use rustls::{NamedGroup, ProtocolVersion, ServerConfig};
use rustls_pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::{TlsAcceptor, TlsConnector};

struct PkiFixture {
    ca_der: CertificateDer<'static>,
    leaf_der: CertificateDer<'static>,
    server_key: PrivateKeyDer<'static>,
}

fn generate_ca_and_leaf(dns_name: &str) -> PkiFixture {
    let mut ca_params = CertificateParams::new(Vec::<String>::new()).expect("CA params");
    ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    let ca_key = KeyPair::generate().expect("CA key");
    let ca = CertifiedIssuer::self_signed(ca_params, ca_key).expect("self-signed CA");

    let leaf_key = KeyPair::generate().expect("leaf key");
    let leaf_params =
        CertificateParams::new(vec![dns_name.to_owned(), "127.0.0.1".to_owned()]).expect("leaf");
    let leaf = leaf_params.signed_by(&leaf_key, &ca).expect("signed leaf");

    PkiFixture {
        ca_der: ca.der().clone(),
        leaf_der: leaf.der().clone(),
        server_key: PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(leaf_key.serialize_der())),
    }
}

async fn run_handshake(
    server_config: ServerConfig,
    pin: [u8; 32],
    strict_pq: bool,
    server_name: &'static str,
) -> Result<(Option<ProtocolVersion>, Option<NamedGroup>), String> {
    let client_config =
        pq_client_config_with_spki_pin(pin, strict_pq).map_err(|e| e.to_string())?;
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind loopback");
    let addr = listener.local_addr().expect("local addr");

    let acceptor = TlsAcceptor::from(Arc::new(server_config));
    let server_task = tokio::spawn(async move {
        let (tcp, _) = listener.accept().await.expect("accept");
        let mut tls = acceptor.accept(tcp).await.map_err(|e| e.to_string())?;
        let mut buf = [0u8; 2];
        let _ = tls.read_exact(&mut buf).await;
        let _ = tls.write_all(&buf).await;
        let _ = tls.flush().await;
        Ok::<(), String>(())
    });

    let connector = TlsConnector::from(Arc::new(client_config));
    let tcp = TcpStream::connect(addr).await.expect("connect");
    let sni = ServerName::try_from(server_name).expect("server name");
    let result = connector.connect(sni, tcp).await;
    match result {
        Ok(mut tls) => {
            let (_, conn) = tls.get_ref();
            let version = conn.protocol_version();
            let kx = conn.negotiated_key_exchange_group().map(|g| g.name());
            tls.write_all(b"ok").await.expect("write");
            tls.flush().await.expect("flush");
            let mut reply = [0u8; 2];
            tls.read_exact(&mut reply).await.expect("read");
            assert_eq!(&reply, b"ok");
            let _ = server_task.await;
            Ok((version, kx))
        }
        Err(err) => {
            let _ = server_task.await;
            Err(err.to_string())
        }
    }
}

/// Risk: malformed DER certificates could panic or yield ambiguous SPKI slices.
#[test]
fn extract_spki_der_rejects_malformed_and_trailing_bytes() {
    let fixture = generate_ca_and_leaf("localhost");
    let spki = extract_spki_der(fixture.leaf_der.as_ref()).expect("valid SPKI");
    assert_eq!(spki[0], 0x30);

    let mut trailing = fixture.leaf_der.as_ref().to_vec();
    trailing.push(0x00);
    assert!(matches!(
        extract_spki_der(&trailing),
        Err(PqError::InvalidDer(_))
    ));
    assert!(matches!(
        extract_spki_der(&[0x30, 0x80, 0x00, 0x00]),
        Err(PqError::InvalidDer(_))
    ));
    assert!(matches!(extract_spki_der(&[]), Err(PqError::InvalidDer(_))));
}

/// Risk: pinned leaf or CA handshakes must negotiate hybrid `X25519MLKEM768`
/// over TLS 1.3 and must reject mismatched pins, unrelated appended CAs, and
/// classical-only servers when `strict_pq` is enabled.
#[tokio::test]
async fn spki_pin_handshakes_enforce_pin_chain_and_strict_pq() {
    let pki = generate_ca_and_leaf("localhost");
    let leaf_pin = spki_sha256(pki.leaf_der.as_ref()).expect("leaf SPKI hash");
    let ca_pin = spki_sha256(pki.ca_der.as_ref()).expect("CA SPKI hash");
    assert_ne!(leaf_pin, ca_pin);

    // 1. Leaf-pinned handshake negotiates X25519MLKEM768.
    let server = pq_server_config(vec![pki.leaf_der.clone()], pki.server_key.clone_key(), true)
        .expect("leaf server config");
    let (ver, kx) = run_handshake(server, leaf_pin, true, "localhost")
        .await
        .expect("leaf pin must succeed");
    assert_eq!(ver, Some(ProtocolVersion::TLSv1_3));
    assert_eq!(kx, Some(NamedGroup::X25519MLKEM768));

    // 2. CA-pinned handshake negotiates X25519MLKEM768.
    let server = pq_server_config(
        vec![pki.leaf_der.clone(), pki.ca_der.clone()],
        pki.server_key.clone_key(),
        true,
    )
    .expect("CA chain server config");
    let (ver, kx) = run_handshake(server, ca_pin, true, "localhost")
        .await
        .expect("CA pin must succeed");
    assert_eq!(ver, Some(ProtocolVersion::TLSv1_3));
    assert_eq!(kx, Some(NamedGroup::X25519MLKEM768));

    // 3. Mismatched pin fails closed.
    let server = pq_server_config(
        vec![pki.leaf_der.clone(), pki.ca_der.clone()],
        pki.server_key.clone_key(),
        true,
    )
    .expect("mismatch server config");
    assert!(
        run_handshake(server, [0x42; 32], true, "localhost")
            .await
            .is_err()
    );

    // 4. Unrelated CA appended to chain with matching SPKI fails closed.
    let unrelated = generate_ca_and_leaf("other.example.test");
    let unrelated_ca_pin = spki_sha256(unrelated.ca_der.as_ref()).expect("unrelated CA hash");
    let server = pq_server_config(
        vec![pki.leaf_der.clone(), unrelated.ca_der],
        pki.server_key.clone_key(),
        true,
    )
    .expect("unrelated CA server config");
    assert!(
        run_handshake(server, unrelated_ca_pin, true, "localhost")
            .await
            .is_err()
    );

    // 5. Classical-only (X25519) server fails when strict_pq is true even with matching pin.
    let mut classical_provider = aws_lc_rs::default_provider();
    classical_provider.kx_groups = vec![aws_lc_rs::kx_group::X25519];
    let classical_server = ServerConfig::builder_with_provider(Arc::new(classical_provider))
        .with_protocol_versions(&[&rustls::version::TLS13])
        .expect("classical server builder")
        .with_no_client_auth()
        .with_single_cert(vec![pki.leaf_der], pki.server_key)
        .expect("classical server config");
    assert!(
        run_handshake(classical_server, leaf_pin, true, "localhost")
            .await
            .is_err()
    );
}

/// Risk: a Hub that renews its certificate while it runs closes the open connections, keeps
/// the old certificate until a restart, or locks out the apps that pin its key.
#[tokio::test]
async fn a_renewed_certificate_keeps_open_connections_and_pins() {
    let key = KeyPair::generate().expect("server key");
    let private_key = || PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key.serialize_der()));
    let [old, new] = [2029, 2031].map(|year| {
        let mut params = CertificateParams::new(vec!["localhost".to_owned()]).expect("params");
        params.not_after = rcgen::date_time_ymd(year, 1, 1);
        params.self_signed(&key).expect("certificate").der().clone()
    });
    let pin = spki_sha256(&old).expect("pin");
    let identity = Arc::new(ServerIdentity::new(vec![old.clone()], private_key()).expect("old"));
    let server = pq_server_config_with_identity(Arc::clone(&identity), true).expect("server");
    let acceptor = TlsAcceptor::from(Arc::new(server));
    let connector = TlsConnector::from(Arc::new(
        pq_client_config_with_spki_pin(pin, true).expect("client"),
    ));
    let connect = async || {
        let (client, server) = tokio::io::duplex(64 * 1024);
        let name = ServerName::try_from("localhost").expect("name");
        let (client, server) =
            tokio::join!(connector.connect(name, client), acceptor.accept(server));
        (client.expect("client"), server.expect("server"))
    };

    let (mut client, mut server) = connect().await;
    let shown = |tls: &tokio_rustls::client::TlsStream<tokio::io::DuplexStream>| {
        tls.get_ref().1.peer_certificates().map(<[_]>::to_vec)
    };
    assert_eq!(shown(&client), Some(vec![old]));

    let other = generate_ca_and_leaf("localhost");
    assert!(
        identity
            .replace(vec![new.clone()], other.server_key)
            .is_err()
    );
    identity
        .replace(vec![new.clone()], private_key())
        .expect("new");

    client.write_all(b"still open").await.expect("write");
    client.flush().await.expect("flush");
    let mut got = [0u8; 10];
    server.read_exact(&mut got).await.expect("read");
    assert_eq!(&got, b"still open");
    let (client, _server) = connect().await;
    assert_eq!(shown(&client), Some(vec![new]));
}
