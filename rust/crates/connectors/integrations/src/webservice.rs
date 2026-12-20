//! SSRF-safe HTTP/HTTPS web service probe with latency measurement and bounded previews.

use std::fmt;
use std::net::IpAddr;
use std::time::{Duration, Instant};

use http::Method;
use http::Request;
use http::header::CONTENT_TYPE;
use http_body_util::{BodyExt, Full};
use hyper::body::{Bytes, Incoming};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use url::{Host, Url};

use crate::{HttpClient, build_http_client, decode_utf8_preview, parse_http_url};

/// Default probe timeout including DNS resolution and preview body read.
pub const DEFAULT_PROBE_TIMEOUT: Duration = Duration::from_secs(5);

/// Default preview size retained from probed HTTP response bodies (4 KiB).
pub const DEFAULT_MAX_BODY_PREVIEW_BYTES: usize = 4096;

/// Settings for [`WebServiceProbe`].
#[derive(Clone, PartialEq, Eq)]
pub struct ProbeConfig {
    /// Allows loopback, RFC 1918/ULA, CGNAT, and non-metadata link-local addresses.
    /// Cloud metadata endpoints remain blocked even when `true`.
    pub allow_private: bool,
    pub timeout: Duration,
    pub max_body_preview_bytes: usize,
    pub ca_pem: Option<String>,
    pub strict_pq: bool,
}

impl Default for ProbeConfig {
    fn default() -> Self {
        Self {
            allow_private: false,
            timeout: DEFAULT_PROBE_TIMEOUT,
            max_body_preview_bytes: DEFAULT_MAX_BODY_PREVIEW_BYTES,
            ca_pem: None,
            strict_pq: false,
        }
    }
}

impl fmt::Debug for ProbeConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProbeConfig")
            .field("allow_private", &self.allow_private)
            .field("timeout", &self.timeout)
            .field("max_body_preview_bytes", &self.max_body_preview_bytes)
            .field("ca_pem", &self.ca_pem.as_deref().map(|_| "[PROVIDED]"))
            .field("strict_pq", &self.strict_pq)
            .finish()
    }
}

/// Errors returned by target validation and [`WebServiceProbe::probe`].
#[derive(Debug, Error)]
pub enum ProbeError {
    #[error("invalid probe target url: {0}")]
    InvalidUrl(String),
    #[error("probe target blocked by SSRF policy: {0}")]
    SsrfBlocked(String),
    #[error("tls configuration failed: {0}")]
    Tls(String),
    #[error("probe timed out")]
    Timeout,
    #[error("transport failure: {0}")]
    Transport(String),
}

/// Measured outcome of probing a single HTTP/HTTPS endpoint.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProbeResult {
    pub url: String,
    pub status_code: u16,
    /// `true` for 2xx and 3xx status codes; redirects are not followed automatically.
    pub ok: bool,
    pub latency_ms: u64,
    pub content_type: Option<String>,
    pub body_preview: String,
    pub body_truncated: bool,
}

/// HTTP/HTTPS web service probe backed by post-quantum TLS 1.3 (`aws-lc-rs`).
#[derive(Clone)]
pub struct WebServiceProbe {
    allow_private: bool,
    timeout: Duration,
    max_body_preview_bytes: usize,
    strict_pq: bool,
    http: HttpClient,
}

impl fmt::Debug for WebServiceProbe {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WebServiceProbe")
            .field("allow_private", &self.allow_private)
            .field("timeout", &self.timeout)
            .field("max_body_preview_bytes", &self.max_body_preview_bytes)
            .field("strict_pq", &self.strict_pq)
            .finish()
    }
}

impl WebServiceProbe {
    /// Creates a probe client using `labtether-pq-crypto` TLS 1.3 settings.
    pub fn new(config: ProbeConfig) -> Result<Self, ProbeError> {
        let http = build_http_client(config.ca_pem.as_deref(), config.strict_pq, false)
            .map_err(ProbeError::Tls)?;
        let timeout = if config.timeout.is_zero() {
            DEFAULT_PROBE_TIMEOUT
        } else {
            config.timeout
        };
        Ok(Self {
            allow_private: config.allow_private,
            timeout,
            max_body_preview_bytes: config.max_body_preview_bytes,
            strict_pq: config.strict_pq,
            http,
        })
    }

    pub fn allow_private(&self) -> bool {
        self.allow_private
    }

    /// Validates a probe URL against scheme and literal-address SSRF rules.
    pub fn validate_target(&self, raw_url: &str) -> Result<Url, ProbeError> {
        validate_probe_target(raw_url, self.allow_private)
    }

    /// Probes `raw_url` with a GET request without following redirects.
    ///
    /// Hostnames are resolved and every returned IP is checked against SSRF
    /// rules before the request is dispatched. Note that `hyper-rustls`'s
    /// default connector resolves hostnames again when opening the socket.
    pub async fn probe(&self, raw_url: &str) -> Result<ProbeResult, ProbeError> {
        let target = self.validate_target(raw_url)?;
        tokio::time::timeout(self.timeout, async {
            self.validate_resolved_target(&target).await?;

            let req = Request::builder()
                .method(Method::GET)
                .uri(target.as_str())
                .body(Full::new(Bytes::new()))
                .map_err(|err| ProbeError::Transport(err.to_string()))?;

            let started = Instant::now();
            let resp = self
                .http
                .request(req)
                .await
                .map_err(|err| ProbeError::Transport(err.to_string()))?;
            let status_code = resp.status().as_u16();
            let content_type = resp
                .headers()
                .get(CONTENT_TYPE)
                .and_then(|value| value.to_str().ok())
                .map(str::to_owned);

            let (body_preview, body_truncated) =
                read_body_preview(resp.into_body(), self.max_body_preview_bytes).await?;
            let latency_ms = started.elapsed().as_millis().min(u128::from(u64::MAX)) as u64;

            Ok(ProbeResult {
                url: target.to_string(),
                status_code,
                ok: (200..400).contains(&status_code),
                latency_ms,
                content_type,
                body_preview,
                body_truncated,
            })
        })
        .await
        .map_err(|_| ProbeError::Timeout)?
    }

    async fn validate_resolved_target(&self, target: &Url) -> Result<(), ProbeError> {
        let Some(Host::Domain(domain)) = target.host() else {
            return Ok(());
        };
        let port = target
            .port_or_known_default()
            .ok_or_else(|| ProbeError::InvalidUrl("target url has no known port".to_owned()))?;
        let addrs: Vec<_> = tokio::net::lookup_host((domain, port))
            .await
            .map_err(|err| ProbeError::Transport(format!("dns lookup failed: {err}")))?
            .collect();
        if addrs.is_empty() {
            return Err(ProbeError::Transport("host did not resolve".to_owned()));
        }
        for addr in addrs {
            validate_ip(addr.ip(), self.allow_private)?;
        }
        Ok(())
    }
}

/// Validates a probe target URL without performing DNS lookups.
///
/// Always rejects non-HTTP(S) schemes, missing hosts, embedded credentials,
/// cloud metadata hosts/IPs, unspecified, multicast, and broadcast addresses.
/// Loopback, private, CGNAT, and non-metadata link-local targets are blocked
/// unless `allow_private` is `true`.
pub fn validate_probe_target(raw_url: &str, allow_private: bool) -> Result<Url, ProbeError> {
    let parsed = parse_http_url(raw_url).map_err(|err| {
        if err.starts_with("unsupported scheme") {
            ProbeError::SsrfBlocked(err)
        } else {
            ProbeError::InvalidUrl(err)
        }
    })?;
    match parsed.host() {
        Some(Host::Ipv4(ip)) => validate_ip(IpAddr::V4(ip), allow_private)?,
        Some(Host::Ipv6(ip)) => validate_ip(IpAddr::V6(ip), allow_private)?,
        Some(Host::Domain(domain)) => validate_domain_host(domain, allow_private)?,
        None => return Err(ProbeError::InvalidUrl("url is missing a host".to_owned())),
    }
    Ok(parsed)
}

fn validate_domain_host(domain: &str, allow_private: bool) -> Result<(), ProbeError> {
    let normalized = domain.trim_end_matches('.').to_ascii_lowercase();
    if is_cloud_metadata_host(&normalized) {
        return Err(ProbeError::SsrfBlocked(format!(
            "cloud metadata host '{normalized}' is blocked"
        )));
    }
    if let Ok(ip) = normalized.parse::<IpAddr>() {
        return validate_ip(ip, allow_private);
    }
    if !allow_private && (normalized == "localhost" || normalized.ends_with(".localhost")) {
        return Err(ProbeError::SsrfBlocked(format!(
            "loopback host '{normalized}' is blocked"
        )));
    }
    Ok(())
}

fn validate_ip(raw_ip: IpAddr, allow_private: bool) -> Result<(), ProbeError> {
    let ip = raw_ip.to_canonical();
    if is_cloud_metadata_ip(ip) {
        return Err(ProbeError::SsrfBlocked(format!(
            "cloud metadata address '{ip}' is blocked"
        )));
    }
    match ip {
        IpAddr::V4(v4) => {
            let octets = v4.octets();
            if octets[0] == 0 {
                return Err(ProbeError::SsrfBlocked(format!(
                    "unspecified address '{v4}' is blocked"
                )));
            }
            if v4.is_multicast() || v4.is_broadcast() {
                return Err(ProbeError::SsrfBlocked(format!(
                    "multicast or broadcast address '{v4}' is blocked"
                )));
            }
            if !allow_private {
                if v4.is_loopback() {
                    return Err(ProbeError::SsrfBlocked(format!(
                        "loopback address '{v4}' is blocked"
                    )));
                }
                if v4.is_link_local() {
                    return Err(ProbeError::SsrfBlocked(format!(
                        "link-local address '{v4}' is blocked"
                    )));
                }
                let is_cgnat = octets[0] == 100 && (octets[1] & 0xc0) == 64;
                if v4.is_private() || is_cgnat {
                    return Err(ProbeError::SsrfBlocked(format!(
                        "private address '{v4}' is blocked"
                    )));
                }
            }
        }
        IpAddr::V6(v6) => {
            let segs = v6.segments();
            if v6.is_unspecified() {
                return Err(ProbeError::SsrfBlocked(format!(
                    "unspecified address '{v6}' is blocked"
                )));
            }
            if v6.is_multicast() {
                return Err(ProbeError::SsrfBlocked(format!(
                    "multicast address '{v6}' is blocked"
                )));
            }
            if !allow_private {
                if v6.is_loopback() {
                    return Err(ProbeError::SsrfBlocked(format!(
                        "loopback address '{v6}' is blocked"
                    )));
                }
                if (segs[0] & 0xffc0) == 0xfe80 {
                    return Err(ProbeError::SsrfBlocked(format!(
                        "link-local address '{v6}' is blocked"
                    )));
                }
                if (segs[0] & 0xfe00) == 0xfc00 {
                    return Err(ProbeError::SsrfBlocked(format!(
                        "private address '{v6}' is blocked"
                    )));
                }
            }
        }
    }
    Ok(())
}

fn is_cloud_metadata_host(normalized: &str) -> bool {
    matches!(
        normalized,
        "metadata.google.internal" | "metadata.goog" | "metadata.azure.internal"
    )
}

fn is_cloud_metadata_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            o == [169, 254, 169, 254] || (o[0] == 169 && o[1] == 254 && o[2] == 170)
        }
        IpAddr::V6(v6) => {
            let s = v6.segments();
            s[0] == 0xfd00 && s[1] == 0x0ec2
        }
    }
}

async fn read_body_preview(
    mut body: Incoming,
    max_preview_bytes: usize,
) -> Result<(String, bool), ProbeError> {
    if max_preview_bytes == 0 {
        while let Some(frame_result) = body.frame().await {
            let frame = frame_result.map_err(|err| ProbeError::Transport(err.to_string()))?;
            if let Ok(chunk) = frame.into_data()
                && !chunk.is_empty()
            {
                return Ok((String::new(), true));
            }
        }
        return Ok((String::new(), false));
    }

    let mut preview = Vec::with_capacity(max_preview_bytes.min(4096));
    let mut truncated = false;
    while let Some(frame_result) = body.frame().await {
        let frame = frame_result.map_err(|err| ProbeError::Transport(err.to_string()))?;
        if let Ok(chunk) = frame.into_data() {
            let remaining = max_preview_bytes.saturating_sub(preview.len());
            if chunk.len() > remaining {
                preview.extend_from_slice(&chunk[..remaining]);
                truncated = true;
                break;
            }
            preview.extend_from_slice(&chunk);
        }
    }
    Ok((
        decode_utf8_preview(&preview, max_preview_bytes, truncated),
        truncated,
    ))
}

#[cfg(test)]
mod tests {
    use super::{ProbeError, validate_probe_target};

    /// Risk: unsafe URL schemes, loopback, private, link-local, or cloud metadata
    /// targets could turn service probes into SSRF primitives.
    #[test]
    fn ssrf_validator_blocks_unsafe_targets_by_default() {
        for blocked in [
            "file:///etc/passwd",
            "ftp://192.0.2.50/file",
            "http://127.0.0.1:8080/health",
            "http://0x7f000001/health",
            "http://[::1]:8080/health",
            "http://[::ffff:127.0.0.1]/health",
            "http://localhost:8080/",
            "http://sub.localhost/",
            "http://169.254.169.254/latest/meta-data/",
            "http://2852039166/latest/meta-data/",
            "http://[::ffff:169.254.169.254]/latest/meta-data/",
            "http://169.254.170.2/v2/credentials",
            "http://[fd00:ec2::254]/latest/meta-data/",
            "http://metadata.google.internal/computeMetadata/v1/",
            "http://10.0.0.1/",
            "http://192.168.1.1/",
            "http://100.64.0.1/",
            "http://[fe80::1]/",
            "http://0.0.0.0/",
        ] {
            assert!(
                matches!(
                    validate_probe_target(blocked, false),
                    Err(ProbeError::SsrfBlocked(_))
                ),
                "expected '{blocked}' to be blocked"
            );
        }
        assert!(validate_probe_target("https://192.0.2.50:8443/status", false).is_ok());
    }

    /// Risk: enabling private network probes must not accidentally expose cloud
    /// metadata services or non-HTTP schemes like `file://`.
    #[test]
    fn allow_private_permits_loopback_but_keeps_metadata_and_file_blocked() {
        assert!(validate_probe_target("http://127.0.0.1:8080/health", true).is_ok());
        assert!(validate_probe_target("http://[::1]:8080/health", true).is_ok());
        assert!(validate_probe_target("http://10.0.0.5:8123/api/", true).is_ok());
        for always_blocked in [
            "file:///etc/passwd",
            "http://169.254.169.254/latest/meta-data/",
            "http://[fd00:ec2::254]/latest/meta-data/",
            "http://metadata.google.internal/",
            "http://0.0.0.0/",
        ] {
            assert!(
                matches!(
                    validate_probe_target(always_blocked, true),
                    Err(ProbeError::SsrfBlocked(_))
                ),
                "expected '{always_blocked}' to stay blocked when allow_private=true"
            );
        }
    }
}
