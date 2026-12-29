//! Trusted roots: the system roots plus an optional private CA file.
//! TLS uses `rustls` backed by `aws-lc-rs`, speaking TLS 1.3 (preferring
//! `X25519MLKEM768`) and TLS 1.2 for compatibility with older hubs.

use std::io::Read;
use std::sync::Arc;

use rustls::RootCertStore;
use rustls_pki_types::CertificateDer;
use rustls_pki_types::pem::PemObject;

use crate::error::{ClientError, path_error};

/// The largest CA file the CLI reads, as in Go.
pub const MAX_CA_FILE_BYTES: u64 = 1024 * 1024;

/// Reads a CA bundle with the Go CLI's checks and messages and returns the
/// certificates it holds.
fn read_ca_file(path: &str) -> Result<Vec<CertificateDer<'static>>, ClientError> {
    let path = path.trim();
    let fail = ClientError::Config;
    let mut file = std::fs::File::open(path).map_err(|e| {
        fail(format!(
            "read TLS CA file: {}",
            path_error("open", path, &e)
        ))
    })?;
    let meta = file.metadata().map_err(|e| {
        fail(format!(
            "inspect TLS CA file: {}",
            path_error("stat", path, &e)
        ))
    })?;
    if !meta.is_file() {
        return Err(fail("TLS CA file must be a regular file".to_string()));
    }
    let mut data = Vec::new();
    file.by_ref()
        .take(MAX_CA_FILE_BYTES + 1)
        .read_to_end(&mut data)
        .map_err(|e| {
            fail(format!(
                "read TLS CA file: {}",
                path_error("read", path, &e)
            ))
        })?;
    if data.len() as u64 > MAX_CA_FILE_BYTES {
        return Err(fail(format!(
            "TLS CA file exceeds {MAX_CA_FILE_BYTES} byte limit"
        )));
    }
    Ok(CertificateDer::pem_slice_iter(&data)
        .filter_map(Result::ok)
        .collect())
}

fn usable(certs: &[CertificateDer<'static>]) -> Vec<CertificateDer<'static>> {
    let mut store = RootCertStore::empty();
    certs
        .iter()
        .filter(|cert| store.add((*cert).clone()).is_ok())
        .cloned()
        .collect()
}

/// Checks a CA file the way `config set-ca` does, without changing any
/// system trust.
pub fn validate_ca_file(path: &str) -> Result<(), ClientError> {
    if usable(&read_ca_file(path)?).is_empty() {
        return Err(ClientError::Config(
            "TLS CA file contains no valid PEM certificates".to_string(),
        ));
    }
    Ok(())
}

/// The trusted roots for one CLI run: the system roots plus any CA file.
/// A CA file with no usable certificate is refused.
pub fn root_certs(ca_file: Option<&str>) -> Result<Arc<RootCertStore>, ClientError> {
    let extra = match ca_file {
        Some(path) => {
            let certs = usable(&read_ca_file(path)?);
            if certs.is_empty() {
                return Err(ClientError::Config(
                    "TLS CA file contains no valid PEM certificates".to_string(),
                ));
            }
            certs
        }
        None => Vec::new(),
    };
    let mut store = RootCertStore::empty();
    for cert in rustls_native_certs::load_native_certs().certs {
        let _ = store.add(cert);
    }
    for cert in extra {
        let _ = store.add(cert);
    }
    Ok(Arc::new(store))
}
