//! How a Docker host is reached: its address and the certificates for TLS.

use std::error::Error;
use std::fmt;
use std::sync::Arc;

use labtether_pq_crypto::{load_pem_certs, load_pem_private_key};
use rustls::ClientConfig;
use rustls::sign::{CertifiedKey, SingleCertAndKey};
use url::Host;

use crate::ConnectorError;

const PLAIN_PORT: u16 = 2375;
const TLS_PORT: u16 = 2376;

/// Certificate and key that a Docker host with `--tlsverify` asks for.
#[derive(Clone, PartialEq, Eq)]
pub struct ClientIdentity {
    pub cert_pem: String,
    pub key_pem: String,
}

impl fmt::Debug for ClientIdentity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ClientIdentity([REDACTED])")
    }
}

/// Address of a Docker host as a person writes it, for example `tcp://docker01:2375`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DockerAddress {
    scheme: &'static str,
    host: String,
    port: u16,
    tls: bool,
}

impl DockerAddress {
    /// Reads `tcp://`, `http://` or `https://` with a host and a port. `tcp` means TLS when
    /// there are certificates. Without a port, Docker's own ports are used.
    pub fn parse(address: &str, has_certificates: bool) -> Result<Self, ConnectorError> {
        let invalid = |reason: &str| ConnectorError::InvalidUrl(reason.to_owned());
        let example = "Write the address like tcp://docker01:2375.";
        let (scheme, rest) = address
            .trim()
            .split_once("://")
            .ok_or_else(|| invalid(example))?;
        let (scheme, tls) = match scheme.to_ascii_lowercase().as_str() {
            "tcp" => ("tcp", has_certificates),
            "https" => ("https", true),
            "http" if has_certificates => {
                return Err(invalid(
                    "Certificates need an address that starts with https:// or tcp://.",
                ));
            }
            "http" => ("http", false),
            _ => {
                return Err(invalid(
                    "The address must start with tcp://, http:// or https://.",
                ));
            }
        };
        let authority = rest.strip_suffix('/').unwrap_or(rest);
        let (host, port) = match authority.rsplit_once(':') {
            // The last colon can be part of an IPv6 address in brackets.
            Some((host, port)) if !port.ends_with(']') => {
                let port = port.parse().ok().filter(|port| *port > 0);
                (host, port.ok_or_else(|| invalid("The port is not valid."))?)
            }
            _ => (authority, if tls { TLS_PORT } else { PLAIN_PORT }),
        };
        // `Host` refuses everything that is not a name or an IP address.
        let host = Host::parse(host).map_err(|_| invalid(example))?;
        Ok(Self {
            scheme,
            host: host.to_string(),
            port,
            tls,
        })
    }

    pub fn uses_tls(&self) -> bool {
        self.tls
    }

    /// The URL that [`crate::DockerClient`] connects to.
    pub fn base_url(&self) -> String {
        let scheme = if self.tls { "https" } else { "http" };
        format!("{scheme}://{}:{}", self.host, self.port)
    }
}

impl fmt::Display for DockerAddress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}://{}:{}", self.scheme, self.host, self.port)
    }
}

/// Makes `config` answer with `identity` when the server asks for a client certificate.
pub(crate) fn use_identity(
    config: &mut ClientConfig,
    identity: &ClientIdentity,
) -> Result<(), ConnectorError> {
    // The parser's own text can quote the file, so it is not passed on.
    let certs = load_pem_certs(identity.cert_pem.as_bytes()).map_err(|_| {
        ConnectorError::InvalidCredential("The client certificate is not a PEM file.".to_owned())
    })?;
    let key = load_pem_private_key(identity.key_pem.as_bytes()).map_err(|_| {
        ConnectorError::InvalidCredential("The client key is not a PEM file.".to_owned())
    })?;
    let pair = CertifiedKey::from_der(certs, key, config.crypto_provider()).map_err(|_| {
        ConnectorError::InvalidCredential(
            "The client key does not belong to the client certificate.".to_owned(),
        )
    })?;
    config.client_auth_cert_resolver = Arc::new(SingleCertAndKey::from(pair));
    Ok(())
}

/// Tells a refused TLS connection apart from a host that does not answer.
pub(crate) fn connection_error(err: &(dyn Error + 'static)) -> ConnectorError {
    let mut cause = Some(err);
    while let Some(current) = cause {
        // An I/O error does not name the error inside it as its source.
        let inner = current
            .downcast_ref::<std::io::Error>()
            .and_then(std::io::Error::get_ref);
        let tls = inner.and_then(|inner| inner.downcast_ref::<rustls::Error>());
        if let Some(tls) = tls.or_else(|| current.downcast_ref()) {
            return ConnectorError::Tls(tls.to_string());
        }
        cause = match inner {
            Some(inner) => Some(inner as &(dyn Error + 'static)),
            None => current.source(),
        };
    }
    ConnectorError::Transport(err.to_string())
}

#[cfg(test)]
mod tests {
    use super::DockerAddress;

    fn connects_to(address: &str, certificates: bool) -> Option<String> {
        let parsed = DockerAddress::parse(address, certificates).ok()?;
        Some(parsed.base_url())
    }

    /// Risk: an address from a form makes the Hub open a file or socket, call another path,
    /// or send a client key without encryption.
    #[test]
    fn address_is_only_a_scheme_a_host_and_a_port() {
        for (address, certificates, expected) in [
            ("tcp://docker01", false, "http://docker01:2375"),
            ("tcp://docker01", true, "https://docker01:2376"),
            (" TCP://192.0.2.10:2375/ ", false, "http://192.0.2.10:2375"),
            ("https://docker01:443", false, "https://docker01:443"),
            (
                "tcp://[2001:db8::1]:2376",
                true,
                "https://[2001:db8::1]:2376",
            ),
            ("http://[2001:db8::1]", false, "http://[2001:db8::1]:2375"),
        ] {
            assert_eq!(
                connects_to(address, certificates).as_deref(),
                Some(expected),
                "{address}"
            );
        }
        for refused in [
            "",
            "docker01:2375",
            "unix:///var/run/docker.sock",
            "file:///etc/passwd",
            "npipe:////./pipe/docker_engine",
            "ssh://demo@docker01",
            "tcp://",
            "tcp://:2375",
            "tcp://docker01:0",
            "tcp://docker01:99999",
            "tcp://docker01:2375/v1.41/images",
            "tcp://demo:secret@docker01:2375",
            "http://docker01:2375?all=1",
            "http://docker01#x",
            "http://docker01 :2375",
        ] {
            assert_eq!(connects_to(refused, false), None, "{refused}");
        }
        assert_eq!(connects_to("http://docker01:2375", true), None);
    }
}
