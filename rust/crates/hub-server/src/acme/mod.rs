//! Pure-Rust RFC 8555 ACME v2 automatic TLS (Let's Encrypt) with HTTP-01 validation
//! and zero-downtime post-quantum TLS 1.3 certificate hot-reload.

pub mod client;
pub mod jws;
pub mod manager;
pub mod resolver;
pub mod storage;
mod wire;

use std::fmt;
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;

use url::Url;

pub use manager::{AcmeHandle, issue_once, start_acme};
pub use resolver::{AcmeChallenges, HotCertResolver, http01_router};

/// Let's Encrypt production ACME v2 directory URL.
pub const LETS_ENCRYPT_PRODUCTION_URL: &str = "https://acme-v02.api.letsencrypt.org/directory";
/// Let's Encrypt staging ACME v2 directory URL (for testing without production rate limits).
pub const LETS_ENCRYPT_STAGING_URL: &str = "https://acme-staging-v02.api.letsencrypt.org/directory";
/// Default TCP bind address for the standalone HTTP-01 challenge listener.
pub const DEFAULT_ACME_HTTP_BIND: &str = "0.0.0.0:80";

/// Configuration for automatic ACME v2 TLS certificate provisioning and renewal.
#[derive(Clone, PartialEq, Eq)]
pub struct AcmeConfig {
    /// DNS hostnames requested on the certificate (HTTP-01 does not support wildcards or IPs).
    pub domains: Vec<String>,
    /// Optional contact email registered on the ACME account (`mailto:<email>`).
    pub email: Option<String>,
    /// ACME v2 directory endpoint URL (production Let's Encrypt by default).
    pub directory_url: String,
    /// Local address where the HTTP-01 `/.well-known/acme-challenge/{token}` server binds.
    pub http_bind: SocketAddr,
    /// Persistent directory for `account.key`, `account.json`, `fullchain.pem`, and `privkey.pem`.
    pub cache_dir: PathBuf,
    /// Whether the Hub's HTTPS listener enforces strict `X25519MLKEM768` post-quantum TLS.
    pub strict_pq: bool,
    /// Allows `http://` ACME directory URLs (disabled in production; for loopback tests only).
    pub allow_insecure_http: bool,
    /// Optional custom root CA PEM for private ACME servers (for example Pebble or test CAs).
    pub ca_pem: Option<String>,
}

impl fmt::Debug for AcmeConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AcmeConfig")
            .field("domains", &self.domains)
            .field("email", &self.email)
            .field("directory_url", &self.directory_url)
            .field("http_bind", &self.http_bind)
            .field("cache_dir", &self.cache_dir)
            .field("strict_pq", &self.strict_pq)
            .field("allow_insecure_http", &self.allow_insecure_http)
            .field("has_ca_pem", &self.ca_pem.is_some())
            .finish()
    }
}

impl AcmeConfig {
    /// Validates domains, directory URL, and optional contact email before starting ACME.
    pub fn validate(&self) -> Result<(), String> {
        if self.domains.is_empty() {
            return Err(
                "ACME requires at least one DNS domain (set LABTETHER_ACME_DOMAINS or a DNS \
                 LABTETHER_EXTERNAL_URL)"
                    .to_owned(),
            );
        }
        for domain in &self.domains {
            validate_dns_domain(domain)?;
        }
        let parsed = Url::parse(&self.directory_url)
            .map_err(|err| format!("invalid ACME directory URL '{}': {err}", self.directory_url))?;
        let allowed_scheme =
            parsed.scheme() == "https" || (self.allow_insecure_http && parsed.scheme() == "http");
        if !allowed_scheme {
            return Err(format!(
                "invalid ACME directory URL '{}': expected https://",
                self.directory_url
            ));
        }
        if let Some(email) = &self.email {
            let trimmed = email.trim();
            if trimmed.is_empty()
                || !trimmed.contains('@')
                || trimmed
                    .chars()
                    .any(|c| c.is_whitespace() || c.is_ascii_control())
            {
                return Err(format!("invalid LABTETHER_ACME_EMAIL '{trimmed}'"));
            }
        }
        Ok(())
    }
}

/// Expands short aliases (`production`, `staging`) or validates a custom ACME directory URL.
pub fn resolve_directory_url(raw: Option<&str>) -> String {
    let Some(trimmed) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return LETS_ENCRYPT_PRODUCTION_URL.to_owned();
    };
    match trimmed.to_ascii_lowercase().as_str() {
        "prod" | "production" => LETS_ENCRYPT_PRODUCTION_URL.to_owned(),
        "staging" | "stage" => LETS_ENCRYPT_STAGING_URL.to_owned(),
        _ => trimmed.to_owned(),
    }
}

/// Parses comma-separated `LABTETHER_ACME_DOMAINS`, falling back to the DNS host of
/// `LABTETHER_EXTERNAL_URL` when unset.
pub fn parse_acme_domains(
    raw_domains: Option<&str>,
    external_url: Option<&str>,
) -> Result<Vec<String>, String> {
    let mut domains = Vec::new();
    if let Some(raw) = raw_domains.map(str::trim).filter(|s| !s.is_empty()) {
        for part in raw.split(',') {
            let normalized = part.trim().trim_end_matches('.').to_ascii_lowercase();
            if normalized.is_empty() {
                continue;
            }
            validate_dns_domain(&normalized)?;
            if !domains.contains(&normalized) {
                domains.push(normalized);
            }
        }
    } else if let Some(url) = external_url.map(str::trim).filter(|s| !s.is_empty()) {
        let parsed = Url::parse(url)
            .map_err(|err| format!("invalid LABTETHER_EXTERNAL_URL '{url}': {err}"))?;
        let Some(host) = parsed.host_str() else {
            return Err("LABTETHER_EXTERNAL_URL has no hostname for ACME".to_owned());
        };
        let normalized = host
            .trim_matches(['[', ']'])
            .trim_end_matches('.')
            .to_ascii_lowercase();
        validate_dns_domain(&normalized)?;
        domains.push(normalized);
    }

    if domains.is_empty() {
        return Err(
            "ACME requires LABTETHER_ACME_DOMAINS or a DNS hostname in LABTETHER_EXTERNAL_URL"
                .to_owned(),
        );
    }
    Ok(domains)
}

/// Validates a DNS domain name suitable for ACME HTTP-01 validation.
pub fn validate_dns_domain(domain: &str) -> Result<(), String> {
    if domain.is_empty() || domain.len() > 253 {
        return Err(format!("invalid ACME domain '{domain}': bad length"));
    }
    if domain.starts_with("*.") {
        return Err(format!(
            "invalid ACME domain '{domain}': wildcard certificates are not supported by HTTP-01"
        ));
    }
    if domain.parse::<IpAddr>().is_ok() {
        return Err(format!(
            "invalid ACME domain '{domain}': IP addresses cannot use ACME HTTP-01"
        ));
    }
    if !domain.contains('.') {
        return Err(format!(
            "invalid ACME domain '{domain}': expected a fully qualified DNS name"
        ));
    }
    for label in domain.split('.') {
        if label.is_empty()
            || label.len() > 63
            || label.starts_with('-')
            || label.ends_with('-')
            || !label
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        {
            return Err(format!("invalid ACME domain '{domain}'"));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Risk: accepting IP literals, wildcards, or malformed hosts causes repeated doomed ACME
    /// orders against Let's Encrypt production rate limits.
    #[test]
    fn parses_and_validates_acme_domains_and_directory_aliases() {
        assert_eq!(
            parse_acme_domains(
                Some("Hub.Example.Test, api.example.test, hub.example.test"),
                None
            )
            .unwrap(),
            vec!["hub.example.test", "api.example.test"]
        );
        assert_eq!(
            parse_acme_domains(None, Some("https://hub.example.test:8443/path")).unwrap(),
            vec!["hub.example.test"]
        );
        assert!(parse_acme_domains(None, Some("https://192.0.2.10:8443")).is_err());
        assert!(parse_acme_domains(Some("*.example.test"), None).is_err());
        assert!(parse_acme_domains(Some("localhost"), None).is_err());
        assert!(parse_acme_domains(None, None).is_err());
        assert_eq!(resolve_directory_url(None), LETS_ENCRYPT_PRODUCTION_URL);
        assert_eq!(
            resolve_directory_url(Some("staging")),
            LETS_ENCRYPT_STAGING_URL
        );
    }
}
