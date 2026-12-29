//! How the Hub reaches one server: the address, the credential, and which certificate counts.

use std::fmt;
use std::net::IpAddr;
use std::time::Duration;

use labtether_client_core::connections::ConnectionKind;
use labtether_connector_docker::{ConnectorError, PortainerClient};
use labtether_connector_integrations::validate_probe_target;
use labtether_connector_proxmox::{ProxmoxClient, ProxmoxError};
use labtether_connector_storage::{PbsClient, StorageError, TrueNasClient, UnraidClient};
use labtether_hub_core::automation::validate_resolved_ip;
use labtether_pq_crypto::{
    CertFingerprint, native_root_cert_store, pq_client_config, pq_client_config_with_cert_pin,
    root_cert_store_from_pem,
};
use rustls::{ClientConfig, RootCertStore};
use tokio::net::lookup_host;
use tokio::time::timeout;
use url::{Host, Url};

use super::Problem;

const DNS_TIMEOUT: Duration = Duration::from_secs(4);
/// Longest wait for one answer of a server.
pub(super) const ANSWER_TIMEOUT: Duration = Duration::from_secs(8);

/// Which certificate of a server the Hub accepts. There is no way to accept any.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Trust {
    /// One that a known authority signed.
    Known,
    /// One that this CA signed, as PEM text.
    Ca(String),
    /// Exactly the one with this fingerprint.
    Pinned(CertFingerprint),
}

impl Trust {
    /// The CA as PEM text, when one was given.
    pub(super) fn ca(&self) -> Option<String> {
        match self {
            Self::Ca(pem) => Some(pem.clone()),
            _ => None,
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Access {
    pub kind: ConnectionKind,
    pub address: Url,
    pub token_id: String,
    pub secret: String,
    pub trust: Trust,
}

impl fmt::Debug for Access {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Access")
            .field("kind", &self.kind)
            .field("address", &self.address.as_str())
            .field("secret", &"[REDACTED]")
            .finish_non_exhaustive()
    }
}

/// Reads an address as a person types it: `pve01`, `192.0.2.10:8006`, or what the browser shows.
pub(super) fn read_address(kind: ConnectionKind, typed: &str) -> Result<Url, Problem> {
    let wrong = |why: &str| Problem::at("address", why);
    let typed = typed.trim();
    if typed.is_empty() {
        return Err(wrong("Enter an address."));
    }
    let has_scheme = typed.contains("://");
    let whole = if has_scheme {
        typed.to_owned()
    } else {
        format!("https://{typed}")
    };
    let mut url = validate_probe_target(&whole, true)
        .map_err(|_| wrong("The Hub cannot connect to this address."))?;
    if url.scheme() != "https" {
        return Err(wrong(
            "Use an address with https, so that nobody on the way can read the token.",
        ));
    }
    if !has_scheme && url.port().is_none() {
        let _ = url.set_port(Some(kind.port()));
    }
    // The browser's address bar also holds what the page shows.
    url.set_query(None);
    url.set_fragment(None);
    Ok(url)
}

/// How the address is shown and saved.
pub(super) fn address_text(url: &Url) -> String {
    url.as_str().trim_end_matches('/').to_owned()
}

impl Access {
    /// The host, as errors name it.
    pub fn host(&self) -> &str {
        self.address.host_str().unwrap_or_default()
    }

    pub(super) fn tls(&self) -> Result<ClientConfig, Problem> {
        let no_tls = |err: labtether_pq_crypto::PqError| {
            eprintln!("labtether-hub: TLS for a connection: {err}");
            Problem::at("ca_cert_pem", "The Hub cannot set up a secure connection.")
        };
        let roots = match &self.trust {
            Trust::Pinned(pinned) => {
                return pq_client_config_with_cert_pin(*pinned).map_err(no_tls);
            }
            Trust::Ca(pem) => root_cert_store_from_pem(pem.as_bytes())
                .map_err(|_| Problem::at("ca_cert_pem", "This is not a PEM certificate."))?,
            // Without known authorities on this machine, no certificate counts as known.
            Trust::Known => native_root_cert_store().unwrap_or_else(|_| RootCertStore::empty()),
        };
        pq_client_config(roots, false).map_err(no_tls)
    }

    /// Checks where the name leads now, because that can change after the address was saved.
    pub(super) async fn check_target(&self) -> Result<(), Problem> {
        let wrong = |why: String| Problem::at("address", why);
        let port = self.address.port_or_known_default().unwrap_or(443);
        let found: Vec<IpAddr> = match self.address.host() {
            Some(Host::Ipv4(ip)) => vec![ip.into()],
            Some(Host::Ipv6(ip)) => vec![ip.into()],
            Some(Host::Domain(name)) => {
                let answer = timeout(DNS_TIMEOUT, lookup_host((name, port))).await;
                let found = answer.ok().and_then(Result::ok);
                found.into_iter().flatten().map(|at| at.ip()).collect()
            }
            None => Vec::new(),
        };
        if found.is_empty() {
            return Err(wrong(format!("The Hub cannot find {}.", self.host())));
        }
        let allowed = found
            .into_iter()
            .all(|ip| validate_resolved_ip(ip, true).is_ok());
        if !allowed {
            return Err(wrong("The Hub cannot connect to this address.".to_owned()));
        }
        Ok(())
    }

    pub(super) fn proxmox(&self) -> Result<ProxmoxClient, Problem> {
        let (address, id) = (self.address.as_str(), &self.token_id);
        ProxmoxClient::with_tls_config(address, id, &self.secret, self.tls()?)
            .map_err(|err| self.refused(&err.into()))
    }

    pub(super) fn portainer(&self) -> Result<PortainerClient, Problem> {
        PortainerClient::with_tls_config(self.address.as_str(), &self.secret, self.tls()?)
            .map(|client| client.with_timeout(ANSWER_TIMEOUT))
            .map_err(|err| self.refused(&err.into()))
    }

    pub(super) fn truenas(&self) -> Result<TrueNasClient, Problem> {
        TrueNasClient::with_tls_config(self.address.as_str(), &self.secret, self.tls()?)
            .map(|client| client.with_timeout(ANSWER_TIMEOUT))
            .map_err(|err| self.refused(&err.into()))
    }

    pub(super) fn pbs(&self) -> Result<PbsClient, Problem> {
        let (address, id) = (self.address.as_str(), &self.token_id);
        PbsClient::with_tls_config(address, id, &self.secret, self.tls()?)
            .map(|client| client.with_timeout(ANSWER_TIMEOUT))
            .map_err(|err| self.refused(&err.into()))
    }

    pub(super) fn unraid(&self) -> Result<UnraidClient, Problem> {
        UnraidClient::with_tls_config(self.address.as_str(), &self.secret, self.tls()?)
            .map(|client| client.with_timeout(ANSWER_TIMEOUT))
            .map_err(|err| self.refused(&err.into()))
    }

    /// The word for the credential of this kind of server.
    pub(super) const fn credential(&self) -> &'static str {
        match self.kind {
            ConnectionKind::Truenas | ConnectionKind::Unraid => "API key",
            ConnectionKind::Portainer => "access token",
            _ => "token",
        }
    }

    pub(super) fn refused(&self, failure: &Failure) -> Problem {
        let (host, label, credential) = (self.host(), self.kind.label(), self.credential());
        match failure {
            Failure::Credential => Problem::at(
                "secret",
                format!("{label} does not accept this {credential}."),
            ),
            Failure::Unreadable => Problem::at(
                "secret",
                format!("This {credential} has characters that none can have."),
            ),
            Failure::Timeout | Failure::Connection => Problem {
                silent: true,
                ..Problem::at("address", format!("No answer from {host}."))
            },
            Failure::NoSuchApi if self.kind == ConnectionKind::Truenas => Problem::at(
                "address",
                format!("{host} has no TrueNAS REST API 2.0, which LabTether needs."),
            ),
            Failure::NoSuchApi if self.kind == ConnectionKind::Unraid => Problem::at(
                "address",
                format!(
                    "{host} has no Unraid GraphQL API (/graphql). Check Unraid OS or Unraid Connect."
                ),
            ),
            Failure::NoSuchApi | Failure::OtherAnswer => Problem::at(
                "address",
                format!("{host} answered, but not as {label}. Check the address and the port."),
            ),
            Failure::ServerError(said) if said.is_empty() => {
                Problem::at("address", format!("{host} answered with an error."))
            }
            Failure::ServerError(said) => Problem::at("address", format!("{host}: {said}")),
        }
    }
}

/// What went wrong with a request, the same for every connector.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Failure {
    /// The server does not accept the token, or the token may not do this.
    Credential,
    /// The credential cannot be sent.
    Unreadable,
    Timeout,
    /// No connection, or no secure one.
    Connection,
    NoSuchApi,
    /// Something answered that is not this product.
    OtherAnswer,
    /// The server's own words, in one line.
    ServerError(String),
}

const MAX_SAID: usize = 200;

impl Failure {
    fn answered(status: u16, said: &str) -> Self {
        match status {
            404 => Self::NoSuchApi,
            500..=599 => {
                let line = said.lines().map(str::trim).find(|line| !line.is_empty());
                let line = line.unwrap_or_default();
                // A web page is no message for a person.
                let line = if line.starts_with('<') { "" } else { line };
                Self::ServerError(line.chars().take(MAX_SAID).collect())
            }
            _ => Self::OtherAnswer,
        }
    }
}

impl From<ProxmoxError> for Failure {
    fn from(err: ProxmoxError) -> Self {
        match err {
            ProxmoxError::Unauthorized { .. } => Self::Credential,
            ProxmoxError::InvalidCredentials(_) => Self::Unreadable,
            ProxmoxError::Timeout => Self::Timeout,
            ProxmoxError::Transport(_) | ProxmoxError::Tls(_) => Self::Connection,
            ProxmoxError::HttpStatus { status, message } => Self::answered(status, &message),
            _ => Self::OtherAnswer,
        }
    }
}

impl From<ConnectorError> for Failure {
    fn from(err: ConnectorError) -> Self {
        match err {
            ConnectorError::Unauthorized => Self::Credential,
            ConnectorError::InvalidCredential(_) => Self::Unreadable,
            ConnectorError::Timeout => Self::Timeout,
            ConnectorError::Transport(_) | ConnectorError::Tls(_) => Self::Connection,
            ConnectorError::HttpStatus { status, message } => Self::answered(status, &message),
            _ => Self::OtherAnswer,
        }
    }
}

impl From<StorageError> for Failure {
    fn from(err: StorageError) -> Self {
        match err {
            StorageError::Unauthorized => Self::Credential,
            StorageError::InvalidInput(_) => Self::Unreadable,
            StorageError::Timeout => Self::Timeout,
            StorageError::Transport(_) | StorageError::InvalidCaPem(_) => Self::Connection,
            StorageError::HttpStatus { status, message } => Self::answered(status, &message),
            _ => Self::OtherAnswer,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{ConnectionKind, address_text, read_address};

    /// Risk: an address copied from the browser is refused, a token goes out unencrypted, or the
    /// Hub is pointed at the metadata service of a cloud.
    #[test]
    fn reads_an_address_and_refuses_unsafe_ones() {
        let read =
            |typed| read_address(ConnectionKind::Proxmox, typed).map(|url| address_text(&url));
        for (typed, saved) in [
            ("pve01", "https://pve01:8006"),
            (" 192.0.2.10:8443 ", "https://192.0.2.10:8443"),
            ("https://pve01:8006/#v1:0:18:4", "https://pve01:8006"),
            ("https://pve.example.test", "https://pve.example.test"),
        ] {
            assert_eq!(read(typed).as_deref(), Ok(saved));
        }
        for refused in [
            "",
            "http://pve01:8006",
            "ftp://pve01",
            "https://root:secret@pve01",
            "169.254.169.254",
            "0.0.0.0",
        ] {
            assert!(read(refused).is_err(), "{refused}");
        }
    }
}
