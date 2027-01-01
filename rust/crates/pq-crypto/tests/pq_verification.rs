//! Verification tests for post-quantum TLS 1.3 (`X25519MLKEM768`) negotiation,
//! strict classical-downgrade rejection, and `AES-256-GCM` at-rest sealing.

use std::sync::Arc;

use labtether_pq_crypto::{
    PqError, SEAL_NONCE_LEN, SEAL_TAG_LEN, SEAL_VERSION, SealKey, is_post_quantum_kx,
    load_pem_certs, load_pem_private_key, pq_client_config, pq_crypto_provider, pq_server_config,
    pq_strict_crypto_provider, root_cert_store_from_pem,
};
use rcgen::{BasicConstraints, CertificateParams, CertifiedIssuer, IsCa, KeyPair};
use rustls::crypto::aws_lc_rs;
use rustls::{ClientConfig, NamedGroup, ProtocolVersion, RootCertStore};
use rustls_pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::{TlsAcceptor, TlsConnector};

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

    let mut roots = RootCertStore::empty();
    roots.add(ca.der().clone()).expect("add CA trust anchor");

    TestPki {
        roots,
        server_certs: vec![server_cert.der().clone()],
        server_key: PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(server_key.serialize_der())),
    }
}

/// Risk: TLS handshakes could silently fall back to classical ECDHE if ML-KEM
/// is missing or misordered in the crypto provider.
#[tokio::test]
async fn tls_handshake_negotiates_x25519_mlkem768() {
    let default_provider = pq_crypto_provider();
    assert_eq!(
        default_provider.kx_groups.first().map(|group| group.name()),
        Some(NamedGroup::X25519MLKEM768)
    );
    let strict_provider = pq_strict_crypto_provider();
    assert_eq!(strict_provider.kx_groups.len(), 1);
    assert_eq!(
        strict_provider.kx_groups[0].name(),
        NamedGroup::X25519MLKEM768
    );

    let pki = generate_test_pki();
    let server_config =
        pq_server_config(pki.server_certs, pki.server_key, true).expect("strict PQ server config");
    let client_config = pq_client_config(pki.roots, true).expect("strict PQ client config");

    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind loopback listener");
    let addr = listener.local_addr().expect("listener local addr");

    let acceptor = TlsAcceptor::from(Arc::new(server_config));
    let server_task = tokio::spawn(async move {
        let (tcp, _) = listener.accept().await.expect("accept TCP connection");
        let mut tls = acceptor.accept(tcp).await.expect("PQ TLS server handshake");
        let (_, conn) = tls.get_ref();
        let version = conn.protocol_version();
        let kx_group = conn.negotiated_key_exchange_group().map(|g| g.name());

        let mut buf = [0u8; 4];
        tls.read_exact(&mut buf).await.expect("server read");
        tls.write_all(&buf).await.expect("server write");
        tls.flush().await.expect("server flush");
        (version, kx_group)
    });

    let connector = TlsConnector::from(Arc::new(client_config));
    let tcp = TcpStream::connect(addr)
        .await
        .expect("connect to loopback server");
    let server_name = ServerName::try_from("localhost").expect("valid DNS server name");
    let mut tls = connector
        .connect(server_name, tcp)
        .await
        .expect("PQ TLS client handshake");

    let (_, client_conn) = tls.get_ref();
    assert_eq!(
        client_conn.protocol_version(),
        Some(ProtocolVersion::TLSv1_3)
    );
    let client_kx = client_conn
        .negotiated_key_exchange_group()
        .expect("client negotiated key exchange group")
        .name();
    assert_eq!(client_kx, NamedGroup::X25519MLKEM768);
    assert!(is_post_quantum_kx(client_kx));

    tls.write_all(b"ping").await.expect("client write");
    tls.flush().await.expect("client flush");
    let mut reply = [0u8; 4];
    tls.read_exact(&mut reply).await.expect("client read");
    assert_eq!(&reply, b"ping");

    let (server_version, server_kx) = server_task.await.expect("server task join");
    assert_eq!(server_version, Some(ProtocolVersion::TLSv1_3));
    let server_kx = server_kx.expect("server negotiated key exchange group");
    assert_eq!(server_kx, NamedGroup::X25519MLKEM768);
    assert!(is_post_quantum_kx(server_kx));
}

/// Risk: a strict internal LabTether server could accept a classical-only
/// handshake downgrade if classical groups remain enabled.
#[tokio::test]
async fn strict_pq_server_rejects_classical_only_client() {
    assert!(!is_post_quantum_kx(NamedGroup::X25519));
    assert!(!is_post_quantum_kx(NamedGroup::secp256r1));
    assert!(!is_post_quantum_kx(NamedGroup::secp384r1));

    let pki = generate_test_pki();
    let server_config =
        pq_server_config(pki.server_certs, pki.server_key, true).expect("strict PQ server config");

    let mut classical_provider = aws_lc_rs::default_provider();
    classical_provider.kx_groups = vec![aws_lc_rs::kx_group::X25519];
    let classical_client_config = ClientConfig::builder_with_provider(Arc::new(classical_provider))
        .with_protocol_versions(&[&rustls::version::TLS13])
        .expect("classical TLS 1.3 client config")
        .with_root_certificates(pki.roots)
        .with_no_client_auth();

    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind loopback listener");
    let addr = listener.local_addr().expect("listener local addr");

    let acceptor = TlsAcceptor::from(Arc::new(server_config));
    let server_task = tokio::spawn(async move {
        let (tcp, _) = listener.accept().await.expect("accept TCP connection");
        acceptor.accept(tcp).await
    });

    let connector = TlsConnector::from(Arc::new(classical_client_config));
    let tcp = TcpStream::connect(addr)
        .await
        .expect("connect to loopback server");
    let server_name = ServerName::try_from("localhost").expect("valid DNS server name");
    let client_result = connector.connect(server_name, tcp).await;
    let server_result = server_task.await.expect("server task join");

    assert!(
        client_result.is_err(),
        "classical-only client must fail handshake against strict PQ server"
    );
    assert!(
        server_result.is_err(),
        "strict PQ server must reject classical-only client"
    );
}

/// Risk: at-rest sealing could reuse nonces, leak key bytes in logs, or accept
/// tampered ciphertext, mismatched AAD, or a different key.
#[test]
fn aes256_gcm_round_trip_and_tamper_rejection() {
    let key = SealKey::generate().expect("generate AES-256-GCM key");
    assert_eq!(format!("{key:?}"), "SealKey([REDACTED])");

    let aad = b"labtether:device-secret:v1";
    let plaintext = b"agent enrollment credential payload";

    let sealed_a = key.seal(aad, plaintext).expect("first seal");
    let sealed_b = key.seal(aad, plaintext).expect("second seal");

    assert_eq!(sealed_a[0], SEAL_VERSION);
    assert_eq!(
        sealed_a.len(),
        1 + SEAL_NONCE_LEN + plaintext.len() + SEAL_TAG_LEN
    );
    assert_ne!(
        &sealed_a[1..1 + SEAL_NONCE_LEN],
        &sealed_b[1..1 + SEAL_NONCE_LEN],
        "each seal must generate a unique random 96-bit nonce"
    );
    assert_ne!(sealed_a, sealed_b);

    assert_eq!(key.open(aad, &sealed_a).expect("open first"), plaintext);
    assert_eq!(key.open(aad, &sealed_b).expect("open second"), plaintext);

    // Empty plaintext must still frame and authenticate cleanly.
    let sealed_empty = key.seal(aad, b"").expect("seal empty");
    assert_eq!(sealed_empty.len(), 1 + SEAL_NONCE_LEN + SEAL_TAG_LEN);
    assert!(key.open(aad, &sealed_empty).expect("open empty").is_empty());

    // Wrong AAD must fail authentication.
    assert!(matches!(
        key.open(b"labtether:wrong-aad", &sealed_a),
        Err(PqError::DecryptFailed)
    ));

    // Flipped bit in ciphertext must fail authentication.
    let mut tampered = sealed_a.clone();
    tampered[1 + SEAL_NONCE_LEN] ^= 0x01;
    assert!(matches!(
        key.open(aad, &tampered),
        Err(PqError::DecryptFailed)
    ));

    // Flipped bit in GCM tag must fail authentication.
    let mut tampered_tag = sealed_a.clone();
    let last_idx = tampered_tag.len() - 1;
    tampered_tag[last_idx] ^= 0x80;
    assert!(matches!(
        key.open(aad, &tampered_tag),
        Err(PqError::DecryptFailed)
    ));

    // Unknown version byte and truncated input must fail explicitly.
    let mut bad_version = sealed_a.clone();
    bad_version[0] = 0x02;
    assert!(matches!(
        key.open(aad, &bad_version),
        Err(PqError::UnsupportedVersion(0x02))
    ));
    assert!(matches!(
        key.open(aad, &sealed_a[..SEAL_NONCE_LEN]),
        Err(PqError::CiphertextTooShort)
    ));

    // Different key must fail decryption.
    let other_key = SealKey::from_bytes([0x5a; 32]).expect("from_bytes key");
    assert_eq!(format!("{other_key:?}"), "SealKey([REDACTED])");
    assert!(matches!(
        other_key.open(aad, &sealed_a),
        Err(PqError::DecryptFailed)
    ));
}

/// Risk: malformed, empty, or mismatched PEM inputs could silently yield empty
/// trust stores or broken TLS configs instead of failing closed at load time.
#[test]
fn pem_helpers_round_trip_and_reject_invalid_material() {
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

    let ca_pem = ca.pem();
    let chain_pem = format!("{}{}", server_cert.pem(), ca_pem);
    let key_pem = server_key.serialize_pem();

    let certs = load_pem_certs(chain_pem.as_bytes()).expect("parse cert chain PEM");
    assert_eq!(certs.len(), 2);
    assert_eq!(certs[0].as_ref(), server_cert.der().as_ref());
    assert_eq!(certs[1].as_ref(), ca.der().as_ref());

    let parsed_key = load_pem_private_key(key_pem.as_bytes()).expect("parse private key PEM");
    assert_eq!(
        parsed_key.secret_der(),
        server_key.serialize_der().as_slice()
    );

    let roots = root_cert_store_from_pem(ca_pem.as_bytes()).expect("build root store from CA PEM");
    assert_eq!(roots.len(), 1);
    pq_server_config(certs, parsed_key, true).expect("server config from PEM");
    pq_client_config(roots, true).expect("client config from PEM");

    // Empty, garbage, truncated, or wrong-type PEM must fail closed.
    let bad_der_pem = b"-----BEGIN CERTIFICATE-----\nYWJj\n-----END CERTIFICATE-----\n";
    let malformed_pem =
        b"-----BEGIN CERTIFICATE-----\nnot-valid-base64!!!\n-----END CERTIFICATE-----\n";
    let bad_cert_inputs: [&[u8]; 4] = [b"", b"not pem data", malformed_pem, key_pem.as_bytes()];
    for bad in bad_cert_inputs {
        assert!(matches!(load_pem_certs(bad), Err(PqError::InvalidPem(_))));
    }
    assert!(matches!(
        root_cert_store_from_pem(bad_der_pem),
        Err(PqError::InvalidPem(_))
    ));
    let bad_key_inputs: [&[u8]; 4] = [b"", b"not pem data", malformed_pem, ca_pem.as_bytes()];
    for bad in bad_key_inputs {
        assert!(matches!(
            load_pem_private_key(bad),
            Err(PqError::InvalidPem(_))
        ));
    }
}

/// Risk: without this setting AWS-LC ends the Hub, agent, command line or app now and then
/// while it starts on a virtual machine, without a message.
#[test]
fn aws_lc_is_built_without_the_check_that_ends_programs() {
    assert_eq!(option_env!("AWS_LC_SYS_NO_JITTER_ENTROPY"), Some("1"));
}
