//! Upgraded duplex exec stream (`Upgrade: tcp`) and verified HTTPS root-CA
//! probing on top of [`EngineEndpoint`].

use std::net::ToSocketAddrs;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use http::{Method, Request, header};
use http_body_util::Full;
use hyper::body::Bytes;
use hyper::client::conn::http1;
use hyper_util::rt::TokioIo;
use labtether_agent_config::docker::trim_unix_scheme;
use labtether_agent_config::gourl;
use labtether_agent_core::tls::verified_root_certs;
use labtether_agent_security::outbound::Outbound;
use rustls::pki_types::{CertificateDer, ServerName};
use tokio::io::{
    AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader, ReadBuf,
};
use tokio::net::TcpStream;
#[cfg(unix)]
use tokio::net::UnixStream;
#[cfg(windows)]
use tokio::net::windows::named_pipe::NamedPipeClient;
use tokio_rustls::TlsConnector;
use tokio_rustls::client::TlsStream;

use super::engine::EngineError;
use super::transport::{Connection, EngineEndpoint, dial_http_validated, read_limited};

const COMPOSE_TLS_PROBE_TIMEOUT: Duration = Duration::from_secs(5);
const COMPOSE_TLS_MAX_BODY: usize = 4096;
const EXEC_HEADER_MAX_BYTES: usize = 64 * 1024;

/// Bidirectional stream obtained after an HTTP/1.1 `Upgrade: tcp` hijack.
pub(crate) enum UpgradeIo {
    #[cfg(unix)]
    Unix(UnixStream),
    #[cfg(windows)]
    NamedPipe(NamedPipeClient),
    Tcp(TcpStream),
    Tls(Box<TlsStream<TcpStream>>),
}

impl AsyncRead for UpgradeIo {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            #[cfg(unix)]
            Self::Unix(s) => Pin::new(s).poll_read(cx, buf),
            #[cfg(windows)]
            Self::NamedPipe(s) => Pin::new(s).poll_read(cx, buf),
            Self::Tcp(s) => Pin::new(s).poll_read(cx, buf),
            Self::Tls(s) => Pin::new(s.as_mut()).poll_read(cx, buf),
        }
    }
}

impl AsyncWrite for UpgradeIo {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        match self.get_mut() {
            #[cfg(unix)]
            Self::Unix(s) => Pin::new(s).poll_write(cx, buf),
            #[cfg(windows)]
            Self::NamedPipe(s) => Pin::new(s).poll_write(cx, buf),
            Self::Tcp(s) => Pin::new(s).poll_write(cx, buf),
            Self::Tls(s) => Pin::new(s.as_mut()).poll_write(cx, buf),
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            #[cfg(unix)]
            Self::Unix(s) => Pin::new(s).poll_flush(cx),
            #[cfg(windows)]
            Self::NamedPipe(s) => Pin::new(s).poll_flush(cx),
            Self::Tcp(s) => Pin::new(s).poll_flush(cx),
            Self::Tls(s) => Pin::new(s.as_mut()).poll_flush(cx),
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            #[cfg(unix)]
            Self::Unix(s) => Pin::new(s).poll_shutdown(cx),
            #[cfg(windows)]
            Self::NamedPipe(s) => Pin::new(s).poll_shutdown(cx),
            Self::Tcp(s) => Pin::new(s).poll_shutdown(cx),
            Self::Tls(s) => Pin::new(s.as_mut()).poll_shutdown(cx),
        }
    }
}

/// Hijacked exec connection carrying any leading bytes buffered past the HTTP
/// upgrade response headers.
pub(crate) struct HijackedStream {
    pub prefix: Vec<u8>,
    pub io: UpgradeIo,
}

impl EngineEndpoint {
    /// Performs a raw HTTP/1.1 `POST /exec/{exec_id}/start` with
    /// `Connection: Upgrade` and `Upgrade: tcp`, returning a bidirectional
    /// hijacked stream (matching Go's `startAndHijackRawUnix` for Unix and
    /// HTTP(S) engines).
    pub async fn upgrade_exec(
        &self,
        exec_id: &str,
        payload: &[u8],
    ) -> Result<HijackedStream, EngineError> {
        let mut io = self.connect_io().await?;
        let uri = self.request_uri(&format!("/exec/{exec_id}/start"));
        let host = self.host_header();
        let req_head = format!(
            "POST {uri} HTTP/1.1\r\nHost: {host}\r\nConnection: Upgrade\r\nUpgrade: tcp\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
            payload.len()
        );
        io.write_all(req_head.as_bytes())
            .await
            .map_err(EngineError::Io)?;
        io.write_all(payload).await.map_err(EngineError::Io)?;
        io.flush().await.map_err(EngineError::Io)?;

        let mut reader = BufReader::new(io);
        let mut status_line = String::new();
        let mut total_header_bytes = 0usize;
        let read_n = reader
            .read_line(&mut status_line)
            .await
            .map_err(EngineError::Io)?;
        if read_n == 0 {
            return Err(EngineError::Io(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "docker exec upgrade closed before status line",
            )));
        }
        total_header_bytes += read_n;
        let trimmed = status_line.trim();
        let code: u16 = trimmed
            .split_whitespace()
            .nth(1)
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| {
                EngineError::Io(std::io::Error::other(format!(
                    "unexpected docker exec status line: {trimmed:?}"
                )))
            })?;

        loop {
            let mut line = String::new();
            let n = reader.read_line(&mut line).await.map_err(EngineError::Io)?;
            if n == 0 {
                return Err(EngineError::Io(std::io::Error::new(
                    std::io::ErrorKind::UnexpectedEof,
                    "docker exec upgrade closed before end of headers",
                )));
            }
            total_header_bytes += n;
            if total_header_bytes > EXEC_HEADER_MAX_BYTES {
                return Err(EngineError::Io(std::io::Error::other(
                    "docker exec upgrade headers exceeded 64 KiB",
                )));
            }
            if line == "\r\n" || line == "\n" {
                break;
            }
        }

        if code >= 300 || (code != 101 && code != 200) {
            let mut body_buf = vec![0u8; 1024];
            let n = tokio::time::timeout(Duration::from_millis(250), reader.read(&mut body_buf))
                .await
                .ok()
                .and_then(Result::ok)
                .unwrap_or(0);
            let msg = String::from_utf8_lossy(&body_buf[..n]).into_owned();
            return Err(EngineError::Io(std::io::Error::other(format!(
                "exec start returned {code}: {msg}"
            ))));
        }

        let prefix = reader.buffer().to_vec();
        let io = reader.into_inner();
        Ok(HijackedStream { prefix, io })
    }

    /// Probes an HTTPS endpoint with a fresh TLS handshake and returns the
    /// verified root CA DER certificates (matching Go's `prepareComposeTLS`).
    pub async fn probe_https_tls_roots(&self) -> Result<Vec<Vec<u8>>, String> {
        let Self::Http(target) = self else {
            return Err("HTTPS Compose collector endpoint is unavailable".to_owned());
        };
        if !target.https {
            return Err("HTTPS Compose collector endpoint is unavailable".to_owned());
        }
        let tls = target
            .tls
            .as_ref()
            .ok_or_else(|| "HTTPS Compose requires a verified HTTP transport".to_owned())?;
        let probe = async {
            let tcp = dial_http_validated(target, COMPOSE_TLS_PROBE_TIMEOUT)
                .await
                .map_err(|_| {
                    "HTTPS Compose could not verify the collector TLS connection".to_owned()
                })?;
            let server_name = ServerName::try_from(target.host.clone()).map_err(|_| {
                "HTTPS Compose requires the collector's original verified hostname".to_owned()
            })?;
            let tls_stream = TlsConnector::from(Arc::clone(&tls.config))
                .connect(server_name.clone(), tcp)
                .await
                .map_err(|_| {
                    "HTTPS Compose could not verify the collector TLS connection".to_owned()
                })?;
            let peer_chain: Vec<CertificateDer<'static>> = tls_stream
                .get_ref()
                .1
                .peer_certificates()
                .map(|certs| certs.iter().map(|c| c.clone().into_owned()).collect())
                .unwrap_or_default();
            if peer_chain.is_empty() {
                return Err(
                    "HTTPS Compose requires a verified, non-redirected Docker response".to_owned(),
                );
            }
            let (mut sender, connection) = http1::handshake(TokioIo::new(tls_stream))
                .await
                .map_err(|_| {
                    "HTTPS Compose could not verify the collector TLS connection".to_owned()
                })?;
            let _driver = Connection(tokio::spawn(async move {
                let _ = connection.await;
            }));
            let req = Request::builder()
                .method(Method::GET)
                .uri(self.request_uri("/_ping"))
                .header(header::HOST, self.host_header())
                .header(header::CONNECTION, "close")
                .body(Full::new(Bytes::new()))
                .map_err(|_| {
                    "HTTPS Compose could not verify the collector TLS connection".to_owned()
                })?;
            let resp = sender.send_request(req).await.map_err(|_| {
                "HTTPS Compose could not verify the collector TLS connection".to_owned()
            })?;
            if resp.status().as_u16() != 200 {
                return Err(
                    "HTTPS Compose requires a verified, non-redirected Docker response".to_owned(),
                );
            }
            let body = read_limited(resp.into_body(), COMPOSE_TLS_MAX_BODY + 1)
                .await
                .map_err(|_| {
                    "HTTPS Compose verification response exceeded its limit or failed".to_owned()
                })?;
            if body.len() > COMPOSE_TLS_MAX_BODY {
                return Err(
                    "HTTPS Compose verification response exceeded its limit or failed".to_owned(),
                );
            }
            let roots = verified_root_certs(&tls.roots, &peer_chain, &server_name);
            if roots.is_empty() {
                return Err("HTTPS Compose has no verified trust roots".to_owned());
            }
            Ok(roots)
        };
        tokio::time::timeout(COMPOSE_TLS_PROBE_TIMEOUT, probe)
            .await
            .map_err(|_| "HTTPS Compose verification timed out".to_owned())?
    }
}

/// Normalizes and validates a Docker endpoint value, matching Go's
/// `normalizeDockerEndpointValue`.
pub(crate) fn normalize_docker_endpoint(raw: &str, outbound: &Outbound) -> Result<String, String> {
    let value = raw.trim();
    if value.is_empty() {
        return Err("docker_endpoint cannot be empty".to_owned());
    }
    if value.to_ascii_lowercase().starts_with("npipe://") {
        let rest = &value["npipe://".len()..];
        if !rest.starts_with("//./pipe/") || rest.len() <= "//./pipe/".len() || rest.contains('\\')
        {
            return Err("docker_endpoint: invalid canonical npipe endpoint".to_owned());
        }
        return Ok(format!("npipe://{rest}"));
    }
    if value.starts_with('/') {
        if value.starts_with("//") || value.starts_with("/\\") {
            return Err(
                "docker_endpoint absolute path must not begin with a network-path prefix"
                    .to_owned(),
            );
        }
        return Ok(value.to_owned());
    }
    if let Some(path) = trim_unix_scheme(value) {
        if path.is_empty() || !path.starts_with('/') {
            return Err("docker_endpoint unix path must be absolute".to_owned());
        }
        return Ok(format!("unix://{path}"));
    }
    let parsed = gourl::parse(value).ok_or_else(|| {
        "docker_endpoint must be an absolute unix path, unix:// path, canonical npipe path, or http(s) URL".to_owned()
    })?;
    if parsed.scheme.is_empty() || parsed.host.is_empty() {
        return Err(
            "docker_endpoint must be an absolute unix path, unix:// path, canonical npipe path, or http(s) URL".to_owned(),
        );
    }
    let scheme = parsed.scheme.trim().to_ascii_lowercase();
    if scheme != "http" && scheme != "https" {
        return Err("docker_endpoint URL scheme must be http or https".to_owned());
    }
    let resolved = Outbound::name_to_resolve(value).and_then(|host| {
        (host.as_str(), 0u16)
            .to_socket_addrs()
            .ok()
            .map(|iter| iter.map(|a| a.ip()).collect::<Vec<_>>())
    });
    outbound
        .check_url(value, resolved.as_deref())
        .map_err(|err| format!("docker_endpoint is not allowed by outbound policy: {err}"))?;
    let stripped = value
        .split(['?', '#'])
        .next()
        .unwrap_or(value)
        .trim_end_matches('/');
    Ok(stripped.to_owned())
}
