//! Finds out why no secure connection to a server came about, and which certificate it shows.

use std::io::ErrorKind;
use std::sync::Arc;
use std::time::Duration;

use labtether_pq_crypto::{CertFingerprint, pq_client_config_to_look};
use rustls::{CertificateError, ClientConfig, Error as TlsError};
use rustls_pki_types::ServerName;
use tokio::net::TcpStream;
use tokio::time::timeout;
use tokio_rustls::TlsConnector;

use super::Problem;
use super::access::{Access, Failure, Trust};

const STEP_TIMEOUT: Duration = Duration::from_secs(4);

enum Handshake {
    Done,
    /// Nothing listens there, or it does not answer.
    Silent,
    Refused(Option<TlsError>),
}

/// Explains a failed connection. The credential is not sent.
pub(super) async fn explain(access: &Access) -> Problem {
    let silent = || access.refused(&Failure::Connection);
    let config = match access.tls() {
        Ok(config) => config,
        Err(problem) => return problem,
    };
    let host = access.host();
    let error = match shake_hands(access, config).await {
        Handshake::Done | Handshake::Silent => return silent(),
        Handshake::Refused(error) => error,
    };
    let Some(TlsError::InvalidCertificate(reason)) = error else {
        return Problem::at(
            "address",
            format!("{host} does not offer TLS 1.3, or does not use TLS on this port."),
        );
    };
    let (field, why) = match (&access.trust, &reason) {
        (Trust::Pinned(_), _) => (
            "fingerprint",
            format!("{host} shows another certificate than the trusted one."),
        ),
        (_, CertificateError::Expired | CertificateError::ExpiredContext { .. }) => (
            "ca_cert_pem",
            format!("The certificate of {host} has expired."),
        ),
        (
            _,
            CertificateError::NotValidForName | CertificateError::NotValidForNameContext { .. },
        ) => (
            "address",
            format!("The certificate is not made for {host}."),
        ),
        (Trust::Ca(_), _) => (
            "ca_cert_pem",
            format!("This CA did not sign the certificate of {host}."),
        ),
        (Trust::Known, _) => (
            "ca_cert_pem",
            format!("No known authority signed the certificate of {host}."),
        ),
    };
    Problem {
        shown: look(access).await,
        ..Problem::at(field, why)
    }
}

/// The fingerprint of the certificate that the server shows.
async fn look(access: &Access) -> Option<CertFingerprint> {
    let (config, seen) = pq_client_config_to_look().ok()?;
    shake_hands(access, config).await;
    seen.get()
}

async fn shake_hands(access: &Access, config: ClientConfig) -> Handshake {
    // The brackets of an IPv6 address belong to the URL.
    let host = access.host().trim_matches(['[', ']']);
    let port = access.address.port_or_known_default().unwrap_or(443);
    let connected = timeout(STEP_TIMEOUT, TcpStream::connect((host, port))).await;
    let Ok(Ok(stream)) = connected else {
        return Handshake::Silent;
    };
    let Ok(name) = ServerName::try_from(host.to_owned()) else {
        return Handshake::Silent;
    };
    let connector = TlsConnector::from(Arc::new(config));
    match timeout(STEP_TIMEOUT, connector.connect(name, stream)).await {
        Ok(Ok(_)) => Handshake::Done,
        // It took the connection and closed it without a word.
        Ok(Err(err))
            if matches!(
                err.kind(),
                ErrorKind::UnexpectedEof | ErrorKind::ConnectionReset | ErrorKind::BrokenPipe
            ) =>
        {
            Handshake::Silent
        }
        Ok(Err(err)) => {
            let inner = err.into_inner();
            let reason = inner.and_then(|inner| inner.downcast::<TlsError>().ok());
            Handshake::Refused(reason.map(|reason| *reason))
        }
        Err(_) => Handshake::Silent,
    }
}
