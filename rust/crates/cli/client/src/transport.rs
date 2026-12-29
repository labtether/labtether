//! Hyper + `tokio-rustls` HTTP/1.1 transport with proxy (`CONNECT` / forward)
//! support and plain error texts for failures.

use std::error::Error as StdError;
use std::io;
use std::pin::Pin;
use std::sync::{Arc, OnceLock};
use std::task::{Context, Poll};
use std::time::Duration;

use data_encoding::BASE64;
use http::Request;
use http::header::{AUTHORIZATION, CONTENT_TYPE, HOST, PROXY_AUTHORIZATION, REFERER};
use http_body_util::Full;
use hyper::body::{Bytes, Incoming};
use hyper::client::conn::http1;
use hyper_util::rt::TokioIo;
use rustls::pki_types::ServerName;
use rustls::{ClientConfig, RootCertStore};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf};
use tokio::net::TcpStream;
use tokio::time::{Instant, timeout, timeout_at};
use tokio_rustls::TlsConnector;
use tokio_rustls::client::TlsStream;
use url::Url;

use crate::proxy::ProxyEnv;

/// Go's transport gives a TLS handshake 10 s (`TLSHandshakeTimeout`).
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

const MAX_PROXY_HEAD_BYTES: usize = 16 * 1024;

fn provider() -> Arc<rustls::crypto::CryptoProvider> {
    static PROVIDER: OnceLock<Arc<rustls::crypto::CryptoProvider>> = OnceLock::new();
    PROVIDER
        .get_or_init(labtether_pq_crypto::pq_crypto_provider)
        .clone()
}

pub(crate) fn tls_config(roots: Arc<RootCertStore>) -> Arc<ClientConfig> {
    let config = ClientConfig::builder_with_provider(provider())
        .with_protocol_versions(&[&rustls::version::TLS13, &rustls::version::TLS12])
        .expect("aws-lc-rs supports TLS 1.3 and TLS 1.2")
        .with_root_certificates(roots)
        .with_no_client_auth();
    Arc::new(config)
}

enum Stream {
    Plain(TcpStream),
    Tls(Box<TlsStream<TcpStream>>),
    TunneledTls(Box<TlsStream<Box<TlsStream<TcpStream>>>>),
}

impl AsyncRead for Stream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Plain(s) => Pin::new(s).poll_read(cx, buf),
            Self::Tls(s) => Pin::new(s).poll_read(cx, buf),
            Self::TunneledTls(s) => Pin::new(s).poll_read(cx, buf),
        }
    }
}

impl AsyncWrite for Stream {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        match self.get_mut() {
            Self::Plain(s) => Pin::new(s).poll_write(cx, buf),
            Self::Tls(s) => Pin::new(s).poll_write(cx, buf),
            Self::TunneledTls(s) => Pin::new(s).poll_write(cx, buf),
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Plain(s) => Pin::new(s).poll_flush(cx),
            Self::Tls(s) => Pin::new(s).poll_flush(cx),
            Self::TunneledTls(s) => Pin::new(s).poll_flush(cx),
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Plain(s) => Pin::new(s).poll_shutdown(cx),
            Self::Tls(s) => Pin::new(s).poll_shutdown(cx),
            Self::TunneledTls(s) => Pin::new(s).poll_shutdown(cx),
        }
    }
}

fn server_name(host: &str) -> Result<ServerName<'static>, String> {
    let bare = host.trim_matches(['[', ']']);
    ServerName::try_from(bare.to_owned()).map_err(|_| "invalid hub host name".to_owned())
}

fn authority(url: &Url) -> Result<String, String> {
    let host = url
        .host_str()
        .filter(|h| !h.is_empty())
        .ok_or_else(|| "invalid hub URL".to_owned())?;
    let port = url.port_or_known_default().unwrap_or(443);
    Ok(format!("{host}:{port}"))
}

fn host_header(url: &Url) -> String {
    let host = url.host_str().unwrap_or_default();
    match url.port() {
        Some(port) => format!("{host}:{port}"),
        None => host.to_owned(),
    }
}

fn proxy_auth_header(proxy: &Url) -> Option<String> {
    if proxy.username().is_empty() && proxy.password().is_none() {
        return None;
    }
    let creds = format!("{}:{}", proxy.username(), proxy.password().unwrap_or(""));
    Some(format!("Basic {}", BASE64.encode(creds.as_bytes())))
}

async fn connect_tcp(host: &str, port: u16) -> Result<TcpStream, String> {
    let bare = host.trim_matches(['[', ']']);
    let stream = TcpStream::connect((bare, port))
        .await
        .map_err(|e| io_text(&e))?;
    let _ = stream.set_nodelay(true);
    Ok(stream)
}

async fn connect_tunnel<S>(
    stream: &mut S,
    target: &str,
    proxy_auth: Option<&str>,
) -> Result<(), String>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let mut req = format!("CONNECT {target} HTTP/1.1\r\nHost: {target}\r\n");
    if let Some(auth) = proxy_auth {
        req.push_str(&format!("Proxy-Authorization: {auth}\r\n"));
    }
    req.push_str("\r\n");
    stream
        .write_all(req.as_bytes())
        .await
        .map_err(|e| io_text(&e))?;
    stream.flush().await.map_err(|e| io_text(&e))?;

    let mut head = Vec::with_capacity(256);
    let mut byte = [0u8; 1];
    while head.len() < MAX_PROXY_HEAD_BYTES {
        let n = stream.read(&mut byte).await.map_err(|e| io_text(&e))?;
        if n == 0 {
            return Err("the proxy refused the connection".to_owned());
        }
        head.push(byte[0]);
        if head.ends_with(b"\r\n\r\n") {
            break;
        }
    }
    let text = String::from_utf8_lossy(&head);
    let status = text
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse::<u16>().ok());
    match status {
        Some(code) if (200..300).contains(&code) => Ok(()),
        _ => Err("the proxy refused the connection".to_owned()),
    }
}

async fn dial_stream(
    url: &Url,
    tls: &Arc<ClientConfig>,
    proxies: &ProxyEnv,
    connect_limit: Duration,
) -> Result<(Stream, Option<String>), String> {
    let host = url
        .host_str()
        .filter(|h| !h.is_empty())
        .ok_or_else(|| "invalid hub URL".to_owned())?;
    let port = url.port_or_known_default().unwrap_or(443);
    let is_https = url.scheme() == "https";
    let proxy_url = match proxies.for_url(url.scheme(), host, port) {
        Some(raw) => {
            let parsed =
                Url::parse(&raw).map_err(|_| "the proxy setting is not a valid URL".to_owned())?;
            if !matches!(parsed.scheme(), "http" | "https")
                || parsed.host_str().is_none_or(str::is_empty)
            {
                return Err("the proxy setting is not a valid URL".to_owned());
            }
            Some(parsed)
        }
        None => None,
    };

    timeout(connect_limit, async move {
        let connector = TlsConnector::from(Arc::clone(tls));
        match proxy_url {
            None => {
                let tcp = connect_tcp(host, port).await?;
                if is_https {
                    let sni = server_name(host)?;
                    let tls_stream = connector.connect(sni, tcp).await.map_err(|e| io_text(&e))?;
                    Ok((Stream::Tls(Box::new(tls_stream)), None))
                } else {
                    Ok((Stream::Plain(tcp), None))
                }
            }
            Some(proxy) => {
                let p_host = proxy.host_str().unwrap_or_default();
                let p_port = proxy.port_or_known_default().unwrap_or(80);
                let proxy_auth = proxy_auth_header(&proxy);
                let tcp = connect_tcp(p_host, p_port).await?;
                let proxy_is_https = proxy.scheme() == "https";

                if is_https {
                    let target = authority(url)?;
                    let sni = server_name(host)?;
                    if proxy_is_https {
                        let p_sni = server_name(p_host)?;
                        let mut p_tls = Box::new(
                            connector
                                .connect(p_sni, tcp)
                                .await
                                .map_err(|e| io_text(&e))?,
                        );
                        connect_tunnel(&mut *p_tls, &target, proxy_auth.as_deref()).await?;
                        let inner = connector
                            .connect(sni, p_tls)
                            .await
                            .map_err(|e| io_text(&e))?;
                        Ok((Stream::TunneledTls(Box::new(inner)), None))
                    } else {
                        let mut tcp = tcp;
                        connect_tunnel(&mut tcp, &target, proxy_auth.as_deref()).await?;
                        let inner = connector.connect(sni, tcp).await.map_err(|e| io_text(&e))?;
                        Ok((Stream::Tls(Box::new(inner)), None))
                    }
                } else if proxy_is_https {
                    let p_sni = server_name(p_host)?;
                    let p_tls = connector
                        .connect(p_sni, tcp)
                        .await
                        .map_err(|e| io_text(&e))?;
                    Ok((Stream::Tls(Box::new(p_tls)), proxy_auth))
                } else {
                    Ok((Stream::Plain(tcp), proxy_auth))
                }
            }
        }
    })
    .await
    .map_err(|_| "timed out".to_owned())?
}

/// Sends one HTTP/1.1 request over direct or proxied TCP/TLS without following redirects.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn send_once(
    url: &Url,
    method: &str,
    api_key: &str,
    content_type: bool,
    referer: Option<&str>,
    body: Option<&[u8]>,
    tls: &Arc<ClientConfig>,
    proxies: &ProxyEnv,
    deadline: Instant,
    connect_timeout: Duration,
) -> Result<http::Response<Incoming>, String> {
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return Err("timed out".to_owned());
    }
    let (stream, forward_proxy_auth) =
        dial_stream(url, tls, proxies, connect_timeout.min(remaining)).await?;

    let target_uri = if forward_proxy_auth.is_some()
        || (url.scheme() == "http"
            && proxies
                .for_url(
                    url.scheme(),
                    url.host_str().unwrap_or_default(),
                    url.port_or_known_default().unwrap_or(80),
                )
                .is_some())
    {
        url.as_str().to_owned()
    } else {
        match url.query() {
            Some(q) => format!("{}?{q}", url.path()),
            None => url.path().to_owned(),
        }
    };

    let mut builder = Request::builder()
        .method(method)
        .uri(&target_uri)
        .header(HOST, host_header(url))
        .header(AUTHORIZATION, format!("Bearer {api_key}"));
    if content_type {
        builder = builder.header(CONTENT_TYPE, "application/json");
    }
    if let Some(referer) = referer {
        builder = builder.header(REFERER, referer);
    }
    if let Some(auth) = forward_proxy_auth {
        builder = builder.header(PROXY_AUTHORIZATION, auth);
    }
    let payload = match body {
        Some(bytes) => Full::new(Bytes::copy_from_slice(bytes)),
        None => Full::new(Bytes::new()),
    };
    let req = builder
        .body(payload)
        .map_err(|_| "the request could not be built".to_owned())?;

    let (mut sender, conn) = timeout_at(deadline, http1::handshake(TokioIo::new(stream)))
        .await
        .map_err(|_| "timed out".to_owned())?
        .map_err(|e| hyper_text(&e))?;

    tokio::spawn(async move {
        let _ = conn.await;
    });

    timeout_at(deadline, sender.send_request(req))
        .await
        .map_err(|_| "timed out".to_owned())?
        .map_err(|e| hyper_text(&e))
}

/// Plain words for a TLS failure.
fn tls_text(err: &rustls::Error) -> String {
    use rustls::{CertificateError as C, Error as Tls};
    match err {
        // BadSignature: a trusted CA has the issuer's name but did not sign it.
        Tls::InvalidCertificate(C::UnknownIssuer | C::BadSignature) => {
            "TLS certificate signed by an unknown authority".into()
        }
        Tls::InvalidCertificate(C::NotValidForName | C::NotValidForNameContext { .. }) => {
            "TLS certificate is not valid for this host name".into()
        }
        Tls::InvalidCertificate(C::Expired | C::ExpiredContext { .. }) => {
            "TLS certificate has expired".into()
        }
        other => format!("TLS failed: {other}"),
    }
}

/// Plain words for a hyper error.
pub fn hyper_text(err: &hyper::Error) -> String {
    let mut source: Option<&(dyn StdError + 'static)> = Some(err);
    while let Some(cur) = source {
        if let Some(io) = cur.downcast_ref::<io::Error>() {
            return io_text(io);
        }
        if let Some(tls) = cur.downcast_ref::<rustls::Error>() {
            return tls_text(tls);
        }
        source = cur.source();
    }
    if err.is_incomplete_message() || err.is_closed() {
        return "the connection closed before the answer was complete".into();
    }
    if err.is_parse() {
        let text = err.to_string();
        if text.to_ascii_lowercase().contains("too large") {
            return "the answer's headers are too large".into();
        }
        return "the answer is not valid HTTP".into();
    }
    format!("{err}")
}

/// Plain words for an I/O failure, such as reading a file body or TLS stream.
pub fn io_text(io: &io::Error) -> String {
    if let Some(inner) = io.get_ref() {
        if let Some(tls) = inner.downcast_ref::<rustls::Error>() {
            return tls_text(tls);
        }
        if let Some(err) = inner.downcast_ref::<hyper::Error>() {
            return hyper_text(err);
        }
    }
    match io.kind() {
        io::ErrorKind::ConnectionRefused => "connection refused".into(),
        io::ErrorKind::ConnectionReset => "the connection was reset".into(),
        io::ErrorKind::TimedOut => "timed out".into(),
        io::ErrorKind::UnexpectedEof => {
            "the connection closed before the answer was complete".into()
        }
        _ => crate::error::errno_text(io),
    }
}
