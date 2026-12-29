//! Docker Engine transport supporting Unix domain sockets and outbound-policy
//! validated HTTP/HTTPS TCP endpoints.
//! Ported from Go's `internal/agentcore/docker/{client.go,client_stream.go}`
//! and `normalizeDockerEndpointValue`.

use std::net::{IpAddr, SocketAddr};
#[cfg(unix)]
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use http::{Method, Request, header};
use http_body_util::{BodyExt, Full};
use hyper::body::{Bytes, Incoming};
use hyper::client::conn::http1;
use hyper_util::rt::TokioIo;
use labtether_agent_config::docker::trim_unix_scheme;
use labtether_agent_config::gourl;
use labtether_agent_core::tls::{client_config_for_roots, system_root_certs};
use labtether_agent_security::outbound::{Outbound, check_ip, normalize_host};
use rustls::ClientConfig;
use rustls::pki_types::{CertificateDer, ServerName};
use tokio::net::TcpStream;
#[cfg(unix)]
use tokio::net::UnixStream;
#[cfg(windows)]
use tokio::net::windows::named_pipe::ClientOptions;
use tokio_rustls::TlsConnector;

use super::engine::{BODY_LIMIT, DIAL_TIMEOUT, EngineError, REQUEST_TIMEOUT};
use super::transport_stream::UpgradeIo;
pub(crate) use super::transport_stream::normalize_docker_endpoint;

const DELETE_ERROR_BODY_LIMIT: usize = 64 * 1024;

#[derive(Debug, Clone)]
pub(crate) struct HttpTarget {
    pub raw_url: String,
    pub https: bool,
    pub host: String,
    pub port: u16,
    pub authority: String,
    pub base_path: String,
    pub outbound: Outbound,
    pub tls: Option<TlsBundle>,
}

#[derive(Debug, Clone)]
pub(crate) struct TlsBundle {
    pub config: Arc<ClientConfig>,
    pub roots: Vec<CertificateDer<'static>>,
}

/// A configured Docker Engine endpoint (Unix socket, Windows named pipe, or HTTP(S)).
#[derive(Debug, Clone)]
pub(crate) enum EngineEndpoint {
    #[cfg(unix)]
    Unix {
        raw: String,
        path: PathBuf,
    },
    #[cfg(windows)]
    NamedPipe {
        raw: String,
        pipe_path: String,
    },
    Http(Box<HttpTarget>),
}

/// Ends a hyper connection driver task when dropped.
pub(crate) struct Connection(pub(crate) tokio::task::JoinHandle<()>);

impl Drop for Connection {
    fn drop(&mut self) {
        self.0.abort();
    }
}

impl EngineEndpoint {
    /// Creates a local Unix domain socket endpoint directly.
    #[cfg(all(test, unix))]
    pub fn unix(path: PathBuf) -> Self {
        let raw = path.display().to_string();
        Self::Unix { raw, path }
    }

    /// Parses a Docker endpoint string (`unix://`, absolute path, `npipe://`,
    /// `http://`, or `https://`). Outbound policy applies on every HTTP(S) connection.
    pub fn parse(endpoint: &str, outbound: &Outbound) -> Result<Self, String> {
        let trimmed = endpoint.trim();
        if trimmed.is_empty() {
            return Err("docker endpoint cannot be empty".to_owned());
        }
        if let Some(stripped) = trim_unix_scheme(trimmed) {
            if !stripped.starts_with('/') {
                return Err("docker unix path must be absolute".to_owned());
            }
            #[cfg(unix)]
            return Ok(Self::Unix {
                raw: trimmed.to_owned(),
                path: PathBuf::from(stripped),
            });
            #[cfg(not(unix))]
            return Err("Docker Unix sockets require Linux or macOS".to_owned());
        }
        if trimmed.starts_with('/') {
            if trimmed.starts_with("//") || trimmed.starts_with("/\\") {
                return Err(
                    "docker absolute path must not begin with a network-path prefix".to_owned(),
                );
            }
            #[cfg(unix)]
            return Ok(Self::Unix {
                raw: trimmed.to_owned(),
                path: PathBuf::from(trimmed),
            });
            #[cfg(not(unix))]
            return Err("Docker Unix sockets require Linux or macOS".to_owned());
        }
        let lower = trimmed.to_ascii_lowercase();
        if lower.starts_with("npipe://") {
            #[cfg(windows)]
            {
                let rest = &trimmed["npipe://".len()..];
                let Some(name) = rest.strip_prefix("//./pipe/") else {
                    return Err("docker_endpoint: invalid canonical npipe endpoint".to_owned());
                };
                if name.is_empty() || name.contains(['\\', '/']) {
                    return Err("docker_endpoint: invalid canonical npipe endpoint".to_owned());
                }
                return Ok(Self::NamedPipe {
                    raw: format!("npipe://{rest}"),
                    pipe_path: format!(r"\\.\pipe\{name}"),
                });
            }
            #[cfg(not(windows))]
            return Err("Docker named pipes require Windows".to_owned());
        }
        if !lower.starts_with("http://") && !lower.starts_with("https://") {
            return Err(format!("unsupported Docker endpoint: {trimmed}"));
        }
        let clean_url = trimmed.trim_end_matches('/').to_owned();
        let parsed = gourl::parse(&clean_url).ok_or_else(|| "invalid Docker URL".to_owned())?;
        let https = parsed.scheme.eq_ignore_ascii_case("https");
        let host = parsed.hostname().to_owned();
        if host.is_empty() {
            return Err("Docker URL host is required".to_owned());
        }
        let port: u16 = if parsed.port().is_empty() {
            if https { 443 } else { 80 }
        } else {
            parsed
                .port()
                .parse()
                .map_err(|_| "invalid Docker URL port".to_owned())?
        };
        let authority = parsed.host.clone();
        let base_path = parsed.escaped_path().trim_end_matches('/').to_owned();
        let tls = if https {
            let roots = system_root_certs();
            let config = client_config_for_roots(&roots).map_err(|e| e.to_string())?;
            Some(TlsBundle { config, roots })
        } else {
            None
        };
        Ok(Self::Http(Box::new(HttpTarget {
            raw_url: clean_url,
            https,
            host,
            port,
            authority,
            base_path,
            outbound: outbound.clone(),
            tls,
        })))
    }

    pub fn raw(&self) -> &str {
        match self {
            #[cfg(unix)]
            Self::Unix { raw, .. } => raw,
            #[cfg(windows)]
            Self::NamedPipe { raw, .. } => raw,
            Self::Http(target) => &target.raw_url,
        }
    }

    pub fn is_https(&self) -> bool {
        matches!(self, Self::Http(target) if target.https)
    }

    pub fn exists_if_unix(&self) -> bool {
        match self {
            #[cfg(unix)]
            Self::Unix { path, .. } => path.exists(),
            #[cfg(windows)]
            Self::NamedPipe { .. } => true,
            Self::Http(_) => true,
        }
    }

    pub fn outbound(&self) -> Option<&Outbound> {
        match self {
            #[cfg(unix)]
            Self::Unix { .. } => None,
            #[cfg(windows)]
            Self::NamedPipe { .. } => None,
            Self::Http(target) => Some(&target.outbound),
        }
    }

    pub(crate) fn request_uri(&self, path: &str) -> String {
        match self {
            #[cfg(unix)]
            Self::Unix { .. } => path.to_owned(),
            #[cfg(windows)]
            Self::NamedPipe { .. } => path.to_owned(),
            Self::Http(target) => {
                if target.base_path.is_empty() {
                    path.to_owned()
                } else {
                    format!("{}{path}", target.base_path)
                }
            }
        }
    }

    pub(crate) fn host_header(&self) -> &str {
        match self {
            #[cfg(unix)]
            Self::Unix { .. } => "localhost",
            #[cfg(windows)]
            Self::NamedPipe { .. } => "localhost",
            Self::Http(target) => &target.authority,
        }
    }

    pub(crate) async fn connect_io(&self) -> Result<UpgradeIo, EngineError> {
        match self {
            #[cfg(unix)]
            Self::Unix { path, .. } => {
                let stream = tokio::time::timeout(DIAL_TIMEOUT, UnixStream::connect(path))
                    .await
                    .map_err(|_| EngineError::Timeout)?
                    .map_err(EngineError::Io)?;
                Ok(UpgradeIo::Unix(stream))
            }
            #[cfg(windows)]
            Self::NamedPipe { pipe_path, .. } => {
                let deadline = tokio::time::Instant::now() + DIAL_TIMEOUT;
                loop {
                    match ClientOptions::new().open(pipe_path) {
                        Ok(client) => return Ok(UpgradeIo::NamedPipe(client)),
                        Err(err) if err.raw_os_error() == Some(231) => {
                            if tokio::time::Instant::now() >= deadline {
                                return Err(EngineError::Timeout);
                            }
                            tokio::time::sleep(Duration::from_millis(50)).await;
                        }
                        Err(err) => return Err(EngineError::Io(err)),
                    }
                }
            }
            Self::Http(target) => {
                let tcp = dial_http_validated(target, DIAL_TIMEOUT).await?;
                if !target.https {
                    return Ok(UpgradeIo::Tcp(tcp));
                }
                let tls = target
                    .tls
                    .as_ref()
                    .ok_or_else(|| EngineError::Io(std::io::Error::other("missing TLS config")))?;
                let server_name = ServerName::try_from(target.host.clone())
                    .map_err(|e| EngineError::Io(std::io::Error::other(e.to_string())))?;
                let stream = tokio::time::timeout(
                    DIAL_TIMEOUT,
                    TlsConnector::from(Arc::clone(&tls.config)).connect(server_name, tcp),
                )
                .await
                .map_err(|_| EngineError::Timeout)?
                .map_err(EngineError::Io)?;
                Ok(UpgradeIo::Tls(Box::new(stream)))
            }
        }
    }

    pub async fn open_request(
        &self,
        method: Method,
        path: &str,
        body: Option<Vec<u8>>,
        content_type: Option<&str>,
    ) -> Result<(hyper::Response<Incoming>, Connection), EngineError> {
        let io = self.connect_io().await?;
        let (mut sender, connection) = http1::handshake(TokioIo::new(io))
            .await
            .map_err(EngineError::Http)?;
        let connection = Connection(tokio::spawn(async move {
            let _ = connection.await;
        }));
        let mut builder = Request::builder()
            .method(method)
            .uri(self.request_uri(path))
            .header(header::HOST, self.host_header());
        if let Some(ct) = content_type {
            builder = builder.header(header::CONTENT_TYPE, ct);
        }
        let payload = Full::new(Bytes::from(body.unwrap_or_default()));
        let request = builder
            .body(payload)
            .map_err(|error| EngineError::Io(std::io::Error::other(error)))?;
        let response = sender
            .send_request(request)
            .await
            .map_err(EngineError::Http)?;
        Ok((response, connection))
    }

    pub async fn get(&self, path: &str) -> Result<Vec<u8>, EngineError> {
        self.request_bytes(Method::GET, path, None, None, BODY_LIMIT, REQUEST_TIMEOUT)
            .await
    }

    pub async fn post(&self, path: &str, timeout: Duration) -> Result<Vec<u8>, EngineError> {
        self.request_bytes(Method::POST, path, None, None, BODY_LIMIT, timeout)
            .await
    }

    pub async fn post_json(
        &self,
        path: &str,
        body: Vec<u8>,
        limit: usize,
        timeout: Duration,
    ) -> Result<Vec<u8>, EngineError> {
        self.request_bytes(
            Method::POST,
            path,
            Some(body),
            Some("application/json"),
            limit,
            timeout,
        )
        .await
    }

    pub async fn delete(&self, path: &str, timeout: Duration) -> Result<(), EngineError> {
        let exchange = async {
            let (response, _connection) =
                self.open_request(Method::DELETE, path, None, None).await?;
            let code = response.status().as_u16();
            let mut body_stream = response.into_body();
            let mut captured = Vec::new();
            while let Some(frame) = body_stream.frame().await {
                if let Ok(chunk) = frame.map_err(EngineError::Http)?.into_data()
                    && captured.len() < DELETE_ERROR_BODY_LIMIT
                {
                    let room = DELETE_ERROR_BODY_LIMIT - captured.len();
                    captured.extend_from_slice(&chunk[..chunk.len().min(room)]);
                }
            }
            if code >= 300 {
                let text = String::from_utf8_lossy(&captured).trim().to_owned();
                return Err(EngineError::Status {
                    path: format!("DELETE {path}"),
                    code,
                    body: text,
                });
            }
            Ok(())
        };
        tokio::time::timeout(timeout, exchange)
            .await
            .map_err(|_| EngineError::Timeout)?
    }

    async fn request_bytes(
        &self,
        method: Method,
        path: &str,
        body: Option<Vec<u8>>,
        content_type: Option<&str>,
        limit: usize,
        timeout: Duration,
    ) -> Result<Vec<u8>, EngineError> {
        let method_prefix = if method == Method::GET {
            String::new()
        } else {
            format!("{method} ")
        };
        let exchange = async {
            let (response, _connection) =
                self.open_request(method, path, body, content_type).await?;
            let code = response.status().as_u16();
            let bytes = read_limited(response.into_body(), limit).await?;
            if code >= 300 {
                let text = String::from_utf8_lossy(&bytes).trim().to_owned();
                return Err(EngineError::Status {
                    path: format!("{method_prefix}{path}"),
                    code,
                    body: text,
                });
            }
            Ok(bytes)
        };
        tokio::time::timeout(timeout, exchange)
            .await
            .map_err(|_| EngineError::Timeout)?
    }
}

pub(crate) async fn dial_http_validated(
    target: &HttpTarget,
    timeout: Duration,
) -> Result<TcpStream, EngineError> {
    let scheme = if target.https { "https" } else { "http" };
    let host = normalize_host(&target.host);
    let ips: Vec<IpAddr> = match host.parse::<IpAddr>() {
        Ok(ip) => vec![ip],
        Err(_) => tokio::time::timeout(
            timeout,
            tokio::net::lookup_host((host.as_str(), target.port)),
        )
        .await
        .map_err(|_| EngineError::Timeout)?
        .map_err(EngineError::Io)?
        .map(|addr| addr.ip())
        .collect(),
    };
    target
        .outbound
        .check_url(&target.raw_url, (!ips.is_empty()).then_some(ips.as_slice()))
        .map_err(|msg| {
            EngineError::Io(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                msg,
            ))
        })?;
    if ips.is_empty() {
        return Err(EngineError::Io(std::io::Error::other(format!(
            "host {host:?} did not resolve"
        ))));
    }
    let private = target.outbound.allow_private(scheme);
    for ip in &ips {
        check_ip(&host, *ip, target.outbound.allow_loopback(), private).map_err(|msg| {
            EngineError::Io(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                msg,
            ))
        })?;
    }
    let mut last_err = None;
    for ip in ips {
        match tokio::time::timeout(
            timeout,
            TcpStream::connect(SocketAddr::new(ip, target.port)),
        )
        .await
        {
            Ok(Ok(stream)) => return Ok(stream),
            Ok(Err(err)) => last_err = Some(EngineError::Io(err)),
            Err(_) => last_err = Some(EngineError::Timeout),
        }
    }
    Err(last_err.unwrap_or(EngineError::Timeout))
}

pub(crate) async fn read_limited(mut body: Incoming, limit: usize) -> Result<Vec<u8>, EngineError> {
    let mut data = Vec::new();
    while let Some(frame) = body.frame().await {
        if let Ok(chunk) = frame.map_err(EngineError::Http)?.into_data() {
            let room = limit.saturating_sub(data.len());
            data.extend_from_slice(&chunk[..chunk.len().min(room)]);
            if data.len() >= limit {
                break;
            }
        }
    }
    Ok(data)
}
