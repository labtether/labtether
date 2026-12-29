//! The Hub API client of the Rust CLI, on `hyper` + `tokio-rustls` with
//! `aws-lc-rs`: the CLI's URL rules, TLS trust, proxy rules, same-origin
//! redirects, size limit and timeout. Error texts are plain words of our
//! own; the exit code comes from the error's type.
#![forbid(unsafe_code)]

pub mod commands_v3;
mod envelope;
pub mod error;
pub mod escape;
pub mod gofloat;
pub mod gojson;
pub mod proxy;
pub mod redact;
mod request;
pub mod tls;
mod transport;

use std::io::Write;
use std::sync::Arc;
use std::time::Duration;

use http::Response;
use http_body_util::BodyExt;
use hyper::body::Incoming;
use serde_json::Value;
use tokio::runtime::Builder;
use tokio::time::{Instant, timeout_at};
use url::Url;

pub use envelope::decode as decode_envelope;
pub use error::ClientError;
pub use proxy::ProxyEnv;
pub use request::Method;
pub use transport::CONNECT_TIMEOUT;

/// The largest Hub answer the CLI reads.
pub const MAX_RESPONSE_BYTES: u64 = 16 * 1024 * 1024;
/// The whole request, redirects included, must finish within this time.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(5 * 60);
/// The largest file `files cat` prints.
pub const MAX_DOWNLOAD_BYTES: u64 = 512 * 1024 * 1024;
/// Redirects followed before the CLI stops.
pub const MAX_REDIRECTS: usize = 10;

/// An API key. It has no `Display`, and `Debug` never shows it, so it cannot
/// reach an error message or a log by accident.
#[derive(Clone)]
pub struct Secret(String);

impl Secret {
    pub fn new(value: impl Into<String>) -> Self {
        Secret(value.into())
    }
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Secret([redacted])")
    }
}

/// Go's `isLoopbackHost`.
pub fn is_loopback_host(host: &str) -> bool {
    let host = host
        .trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_ascii_lowercase();
    let host = host.strip_suffix('.').unwrap_or(&host);
    if host == "localhost" {
        return true;
    }
    match host.parse::<std::net::IpAddr>() {
        Ok(std::net::IpAddr::V4(ip)) => ip.octets()[0] == 127,
        Ok(std::net::IpAddr::V6(ip)) => {
            ip.is_loopback() || ip.to_ipv4_mapped().is_some_and(|v4| v4.octets()[0] == 127)
        }
        Err(_) => false,
    }
}

/// The Go CLI's `ValidateBaseURL` rules, with the `url` crate parsing:
/// HTTPS, or plain HTTP to a loopback address only; no credentials, query
/// or fragment in the URL. The messages are the Go CLI's.
pub fn validate_base_url(raw: &str) -> Result<(), String> {
    let parsed = Url::parse(raw.trim()).map_err(|_| "invalid hub URL".to_string())?;
    let host = parsed.host_str().unwrap_or_default();
    if host.is_empty() || !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("invalid hub URL".to_string());
    }
    if parsed.query().is_some() || parsed.fragment().is_some() {
        return Err("hub URL must not include a query or fragment".to_string());
    }
    match parsed.scheme() {
        "https" => Ok(()),
        "http" if is_loopback_host(host) => Ok(()),
        "http" => Err(format!(
            "refusing to send API credentials over plaintext HTTP to non-loopback host \"{}\"",
            host.trim_start_matches('[').trim_end_matches(']')
        )),
        _ => Err("hub URL must use HTTPS (HTTP is allowed only for loopback)".to_string()),
    }
}

/// The URL text for messages: any password replaced, as Go's `Redacted`.
fn shown(url: &Url) -> String {
    let mut copy = url.clone();
    if copy.password().is_some() {
        let _ = copy.set_password(Some("xxxxx"));
    }
    copy.to_string()
}

fn same_origin(a: &Url, b: &Url) -> bool {
    a.scheme() == b.scheme() && a.host_str() == b.host_str() && a.port() == b.port()
}

pub struct Client {
    pub(crate) base_url: String,
    pub(crate) api_key: Secret,
    pub(crate) tls: Arc<rustls::ClientConfig>,
    pub(crate) proxy: ProxyEnv,
    /// The deadline for one request, redirects included; tests shorten it.
    pub timeout: Duration,
    /// The deadline for connect, proxy setup and TLS handshake; tests shorten it.
    pub connect_timeout: Duration,
}

impl Client {
    /// Builds a client. A bad CA file is a settings error.
    pub fn new(
        base_url: &str,
        api_key: Secret,
        ca_file: Option<&str>,
        proxy: ProxyEnv,
    ) -> Result<Self, ClientError> {
        let ca_file = ca_file.filter(|path| !path.trim().is_empty());
        let roots = tls::root_certs(ca_file)?;
        Ok(Client {
            base_url: base_url.trim().trim_end_matches('/').to_string(),
            api_key: Secret::new(api_key.expose().trim()),
            tls: transport::tls_config(roots),
            proxy,
            timeout: DEFAULT_TIMEOUT,
            connect_timeout: CONNECT_TIMEOUT,
        })
    }

    /// `GET path` and the decoded `data` payload.
    pub fn get(&self, path: &str) -> Result<Value, ClientError> {
        let (status, body) = self.fetch(path)?;
        envelope::decode(status, &body)
    }

    /// `method path` with an optional JSON body (POST and PATCH), and the
    /// decoded `data` payload.
    pub fn send(
        &self,
        method: Method,
        path: &str,
        body: Option<&[u8]>,
    ) -> Result<Value, ClientError> {
        let (status, body) = run_sync(async {
            let deadline = Instant::now() + self.timeout;
            let response = self.open_async(method, path, body, deadline).await?;
            read_limited(response, deadline).await
        })?;
        envelope::decode(status, &body)
    }

    /// `GET path` with same-origin redirects followed: the final status and
    /// body (at most 16 MiB).
    pub fn fetch(&self, path: &str) -> Result<(u16, Vec<u8>), ClientError> {
        run_sync(async {
            let deadline = Instant::now() + self.timeout;
            let response = self.open_async(Method::Get, path, None, deadline).await?;
            read_limited(response, deadline).await
        })
    }

    /// The Go CLI's `Download`: a file body that is not a JSON envelope,
    /// written to `out` as it arrives, at most 512 MiB. An error status
    /// gives the Hub's message, or "request failed (status N)".
    pub fn download(&self, path: &str, out: &mut dyn Write) -> Result<(), ClientError> {
        run_sync(async {
            let deadline = Instant::now() + self.timeout;
            let response = self.open_async(Method::Get, path, None, deadline).await?;
            let status = response.status().as_u16();
            if !(200..300).contains(&status) {
                let (_, body) = read_limited(response, deadline).await?;
                return Err(envelope::download_error(status, &body));
            }
            let declared = response
                .headers()
                .get("content-length")
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.trim().parse::<u64>().ok());
            if declared.is_some_and(|length| length > MAX_DOWNLOAD_BYTES) {
                return Err(too_large(MAX_DOWNLOAD_BYTES));
            }
            let mut body = response.into_body();
            let mut written: u64 = 0;
            while let Some(frame) = next_frame(&mut body, deadline).await? {
                let Ok(chunk) = frame.into_data() else {
                    continue;
                };
                if chunk.is_empty() {
                    continue;
                }
                let next_total = written.saturating_add(chunk.len() as u64);
                if next_total > MAX_DOWNLOAD_BYTES {
                    return Err(too_large(MAX_DOWNLOAD_BYTES));
                }
                out.write_all(&chunk).map_err(|e| {
                    ClientError::Failed(format!("write output: {}", error::errno_text(&e)))
                })?;
                written = next_total;
            }
            Ok(())
        })
    }
}

fn run_sync<T>(
    fut: impl std::future::Future<Output = Result<T, ClientError>>,
) -> Result<T, ClientError> {
    let rt = Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| ClientError::Failed(format!("start runtime: {e}")))?;
    rt.block_on(fut)
}

fn too_large(limit: u64) -> ClientError {
    ClientError::Failed(format!("response exceeds {limit} byte limit"))
}

async fn next_frame(
    body: &mut Incoming,
    deadline: Instant,
) -> Result<Option<hyper::body::Frame<hyper::body::Bytes>>, ClientError> {
    match timeout_at(deadline, body.frame()).await {
        Ok(Some(Ok(frame))) => Ok(Some(frame)),
        Ok(Some(Err(e))) => Err(ClientError::Failed(format!(
            "read response: {}",
            transport::hyper_text(&e)
        ))),
        Ok(None) => Ok(None),
        Err(_) => Err(ClientError::Failed("read response: timed out".to_owned())),
    }
}

/// Reads an answer's body, at most 16 MiB.
async fn read_limited(
    response: Response<Incoming>,
    deadline: Instant,
) -> Result<(u16, Vec<u8>), ClientError> {
    let status = response.status().as_u16();
    let declared = response
        .headers()
        .get("content-length")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<u64>().ok());
    if declared.is_some_and(|length| length > MAX_RESPONSE_BYTES) {
        return Err(too_large(MAX_RESPONSE_BYTES));
    }
    let mut body = response.into_body();
    let mut out = Vec::new();
    while let Some(frame) = next_frame(&mut body, deadline).await? {
        let Ok(chunk) = frame.into_data() else {
            continue;
        };
        if (out.len() as u64).saturating_add(chunk.len() as u64) > MAX_RESPONSE_BYTES {
            return Err(too_large(MAX_RESPONSE_BYTES));
        }
        out.extend_from_slice(&chunk);
    }
    Ok((status, out))
}

#[cfg(test)]
mod tests {
    use super::validate_base_url;

    // Fault: the Rust CLI accepted a Hub URL the Go CLI refuses, so an API
    // key could go over plain HTTP to another machine, or with credentials
    // or a query in the URL.
    #[test]
    fn base_url_rules_match_go() {
        for ok in [
            "https://nas01:8443",
            "http://127.0.0.1:8080",
            "http://localhost",
            "http://[::1]:80",
            "https://nas01/prefix",
        ] {
            assert_eq!(validate_base_url(ok), Ok(()), "{ok}");
        }
        assert_eq!(
            validate_base_url("http://192.0.2.10:8443"),
            Err("refusing to send API credentials over plaintext HTTP to non-loopback host \"192.0.2.10\"".into())
        );
        for bad in [
            "not a url",
            "https://user:pw@nas01",
            "https://user@nas01",
            "https://nas 01",
        ] {
            assert_eq!(
                validate_base_url(bad),
                Err("invalid hub URL".into()),
                "{bad}"
            );
        }
        assert_eq!(
            validate_base_url("https://nas01?a=1"),
            Err("hub URL must not include a query or fragment".into())
        );
        assert_eq!(
            validate_base_url("https://nas01#x"),
            Err("hub URL must not include a query or fragment".into())
        );
        assert_eq!(
            validate_base_url("ftp://nas01"),
            Err("hub URL must use HTTPS (HTTP is allowed only for loopback)".into())
        );
    }
}
