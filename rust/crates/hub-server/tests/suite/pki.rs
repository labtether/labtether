//! Process-wide cached self-signed PKI shared across `hub-server` integration tests.

use std::sync::OnceLock;

use labtether_pq_crypto::{load_pem_certs, load_pem_private_key, root_cert_store_from_pem};
use rcgen::{BasicConstraints, CertificateParams, CertifiedIssuer, IsCa, KeyPair};
use rustls::RootCertStore;
use rustls_pki_types::{CertificateDer, PrivateKeyDer};

pub struct SharedTestPki {
    ca_pem: Vec<u8>,
    roots: RootCertStore,
    server_certs: Vec<CertificateDer<'static>>,
    server_key: PrivateKeyDer<'static>,
}

impl SharedTestPki {
    pub fn ca_pem(&self) -> &[u8] {
        &self.ca_pem
    }

    pub fn roots(&self) -> RootCertStore {
        self.roots.clone()
    }

    pub fn server_certs(&self) -> Vec<CertificateDer<'static>> {
        self.server_certs.clone()
    }

    pub fn server_key(&self) -> PrivateKeyDer<'static> {
        self.server_key.clone_key()
    }
}

static SHARED_TEST_PKI: OnceLock<SharedTestPki> = OnceLock::new();

pub fn shared_test_pki() -> &'static SharedTestPki {
    SHARED_TEST_PKI.get_or_init(|| {
        let mut ca_params = CertificateParams::new(Vec::<String>::new()).expect("CA params");
        ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        let ca = CertifiedIssuer::self_signed(ca_params, KeyPair::generate().expect("CA key"))
            .expect("self-signed CA");
        let key = KeyPair::generate().expect("server key");
        let params = CertificateParams::new(vec!["localhost".into(), "127.0.0.1".into()])
            .expect("server params");
        let cert = params.signed_by(&key, &ca).expect("leaf cert");
        let ca_pem = ca.pem().into_bytes();
        SharedTestPki {
            roots: root_cert_store_from_pem(&ca_pem).expect("CA roots"),
            server_certs: load_pem_certs(cert.pem().as_bytes()).expect("leaf PEM"),
            server_key: load_pem_private_key(key.serialize_pem().as_bytes()).expect("key PEM"),
            ca_pem,
        }
    })
}
