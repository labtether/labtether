//! Process-wide cached PKI for `ui-desktop` PQ HTTPS integration tests.

use std::sync::OnceLock;

use labtether_pq_crypto::{load_pem_certs, load_pem_private_key};
use rcgen::{BasicConstraints, CertificateParams, CertifiedIssuer, IsCa, KeyPair};
use rustls_pki_types::{CertificateDer, PrivateKeyDer};

pub struct SharedTestPki {
    ca_pem: Vec<u8>,
    server_certs: Vec<CertificateDer<'static>>,
    server_key: PrivateKeyDer<'static>,
}

impl SharedTestPki {
    pub fn ca_pem(&self) -> Vec<u8> {
        self.ca_pem.clone()
    }

    pub fn server_certs(&self) -> Vec<CertificateDer<'static>> {
        self.server_certs.clone()
    }

    pub fn server_key(&self) -> PrivateKeyDer<'static> {
        self.server_key.clone_key()
    }
}

static SHARED_TEST_PKI: OnceLock<SharedTestPki> = OnceLock::new();
static UNTRUSTED_CA_PEM: OnceLock<Vec<u8>> = OnceLock::new();

pub fn shared_test_pki() -> &'static SharedTestPki {
    SHARED_TEST_PKI.get_or_init(|| {
        let mut ca_params = CertificateParams::new(Vec::<String>::new()).expect("CA cert params");
        ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        let ca = CertifiedIssuer::self_signed(ca_params, KeyPair::generate().expect("CA key"))
            .expect("self-signed CA");
        let server_key = KeyPair::generate().expect("server key pair");
        let sans = vec!["localhost".to_owned(), "127.0.0.1".to_owned()];
        let server_cert = CertificateParams::new(sans)
            .expect("server cert params")
            .signed_by(&server_key, &ca)
            .expect("signed server cert");
        let certs = load_pem_certs(server_cert.pem().as_bytes()).expect("parse server cert PEM");
        let key =
            load_pem_private_key(server_key.serialize_pem().as_bytes()).expect("parse key PEM");
        SharedTestPki {
            ca_pem: ca.pem().into_bytes(),
            server_certs: certs,
            server_key: key,
        }
    })
}

pub fn untrusted_ca_pem() -> &'static [u8] {
    UNTRUSTED_CA_PEM.get_or_init(|| {
        let mut ca_params = CertificateParams::new(Vec::<String>::new()).expect("CA cert params");
        ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        let ca = CertifiedIssuer::self_signed(ca_params, KeyPair::generate().expect("CA key"))
            .expect("self-signed untrusted CA");
        ca.pem().into_bytes()
    })
}
