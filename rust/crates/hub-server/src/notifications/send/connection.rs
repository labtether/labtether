//! Connections of the Hub to the servers of the channels.
//!
//! The Hub checks every address that a name stands for and connects to that same address, so
//! a name cannot point somewhere else between the check and the connection. The rules are the
//! ones for webhooks: the person's own network is fine, addresses that only a cloud provider
//! uses are not, and nothing leaves the own network without encryption.

use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use labtether_hub_core::automation::validate_resolved_ip;
use labtether_pq_crypto::{native_root_cert_store, pq_client_config, root_cert_store_from_pem};
use rustls::{CertificateError, RootCertStore};
use rustls_pki_types::ServerName;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio::time::timeout;
use tokio_rustls::TlsConnector;

use super::SendError;

const CONNECT_WITHIN: Duration = Duration::from_secs(5);

pub(super) trait Stream: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> Stream for T {}
pub(super) type BoxStream = Box<dyn Stream>;

/// Opens a connection to `host`, a name or an address without brackets.
pub(super) async fn connect(
    host: &str,
    port: u16,
    encrypted: bool,
) -> Result<TcpStream, SendError> {
    let not_found = || SendError::for_now(format!("The address {host} was not found."));
    let found = timeout(CONNECT_WITHIN, tokio::net::lookup_host((host, port))).await;
    let addresses: Vec<SocketAddr> = match found {
        Ok(Ok(found)) => found.collect(),
        _ => return Err(not_found()),
    };
    if addresses.is_empty() {
        return Err(not_found());
    }
    for address in &addresses {
        check_address(host, address.ip(), encrypted)?;
    }
    for address in addresses {
        if let Ok(Ok(stream)) = timeout(CONNECT_WITHIN, TcpStream::connect(address)).await {
            let _ = stream.set_nodelay(true);
            return Ok(stream);
        }
    }
    Err(SendError::no_answer(host))
}

fn check_address(host: &str, ip: IpAddr, encrypted: bool) -> Result<(), SendError> {
    if validate_resolved_ip(ip, true).is_err() {
        return Err(SendError::refused(format!(
            "The Hub does not send to {host}."
        )));
    }
    if !encrypted && validate_resolved_ip(ip, false).is_ok() {
        return Err(SendError::refused(format!(
            "{host} is outside your network, so it needs an encrypted connection."
        )));
    }
    Ok(())
}

/// Checks the text of a CA certificate.
pub(in super::super) fn check_ca(pem: &str) -> Result<RootCertStore, String> {
    root_cert_store_from_pem(pem.as_bytes())
        .map_err(|_| "This is not a CA certificate in PEM text.".to_owned())
}

/// Encrypts a connection and checks who is on the other side. With `ca_pem` only certificates
/// of that CA count, without it those that this computer trusts.
pub(super) async fn encrypt(
    stream: BoxStream,
    host: &str,
    ca_pem: Option<&str>,
) -> Result<BoxStream, SendError> {
    let roots = match ca_pem.filter(|pem| !pem.trim().is_empty()) {
        Some(pem) => check_ca(pem).map_err(SendError::refused)?,
        None => native_root_cert_store().map_err(|_| {
            SendError::refused("The computer of the Hub has no list of trusted certificates.")
        })?,
    };
    // Many mail servers still speak TLS 1.2, so the post-quantum exchange is preferred here
    // and not required.
    let config = pq_client_config(roots, false)
        .map_err(|_| SendError::refused("The Hub could not set up an encrypted connection."))?;
    let name = ServerName::try_from(host.to_owned())
        .map_err(|_| SendError::refused(format!("{host} is not the name of a server.")))?;
    let connecting = TlsConnector::from(Arc::new(config)).connect(name, stream);
    match timeout(CONNECT_WITHIN, connecting).await {
        Ok(Ok(stream)) => Ok(Box::new(stream)),
        Ok(Err(error)) => Err(not_encrypted(host, &error)),
        Err(_) => Err(SendError::no_answer(host)),
    }
}

fn not_encrypted(host: &str, error: &std::io::Error) -> SendError {
    let inner = error.get_ref();
    let inner = inner.and_then(|inner| inner.downcast_ref::<rustls::Error>());
    let why = match inner {
        Some(rustls::Error::InvalidCertificate(why)) => why,
        Some(rustls::Error::InvalidMessage(_)) => {
            return SendError::refused(format!(
                "{host} does not answer encrypted on this port. Check the port and the encryption."
            ));
        }
        _ => {
            return SendError::for_now(format!("No encrypted connection to {host}."));
        }
    };
    SendError::refused(match why {
        CertificateError::Expired | CertificateError::ExpiredContext { .. } => {
            format!("The certificate of {host} has expired.")
        }
        CertificateError::NotValidForName | CertificateError::NotValidForNameContext { .. } => {
            format!("The certificate of {host} is for another name.")
        }
        _ => format!("The Hub does not trust the certificate of {host}. Add its CA certificate."),
    })
}
