//! Bounded raw HTTP transport over [`HubClient`]'s post-quantum TLS 1.3 stack.

use http::header::{AUTHORIZATION, HeaderName, HeaderValue};
use http::{Method, Request, Uri};
use http_body_util::{BodyExt, Full};
use hyper::body::{Bytes, Incoming};
use url::Url;

use crate::{ClientError, HubClient};

/// Maximum response body size permitted by [`HubClient::send_raw_request`] (64 MiB).
pub const MAX_RAW_RESPONSE_BYTES: usize = 64 * 1024 * 1024;

/// A single raw HTTP header name/value pair.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawHttpHeader {
    pub name: String,
    pub value: String,
}

/// Raw HTTP response returned by [`HubClient::send_raw_request`] for any status code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawHttpResponse {
    pub status: u16,
    pub headers: Vec<RawHttpHeader>,
    pub body: Vec<u8>,
}

fn parse_method(method: &str) -> Result<Method, ClientError> {
    if method.eq_ignore_ascii_case("GET") {
        Ok(Method::GET)
    } else if method.eq_ignore_ascii_case("POST") {
        Ok(Method::POST)
    } else if method.eq_ignore_ascii_case("PUT") {
        Ok(Method::PUT)
    } else if method.eq_ignore_ascii_case("PATCH") {
        Ok(Method::PATCH)
    } else if method.eq_ignore_ascii_case("DELETE") {
        Ok(Method::DELETE)
    } else if method.eq_ignore_ascii_case("HEAD") {
        Ok(Method::HEAD)
    } else {
        Err(ClientError::InvalidUrl(format!(
            "unsupported HTTP method: {method}"
        )))
    }
}

fn resolve_target_url(base_url: &Url, path: &str) -> Result<Uri, ClientError> {
    if path.chars().any(char::is_control) {
        return Err(ClientError::InvalidUrl(
            "request path must not contain control characters".to_owned(),
        ));
    }
    let trimmed = path.trim();
    let first_segment = trimmed.split(['/', '?', '#']).next().unwrap_or_default();
    if trimmed.is_empty()
        || trimmed.chars().any(char::is_whitespace)
        || trimmed.contains("://")
        || trimmed.starts_with("//")
        || trimmed.starts_with('\\')
        || trimmed.starts_with("/\\")
        || (!trimmed.starts_with('/') && first_segment.contains(':'))
    {
        return Err(ClientError::InvalidUrl(
            "request path must be a relative path on the configured hub".to_owned(),
        ));
    }
    let normalized = if trimmed.starts_with('/') {
        trimmed.to_owned()
    } else {
        format!("/{trimmed}")
    };
    let target = base_url
        .join(&normalized)
        .map_err(|e| ClientError::InvalidUrl(e.to_string()))?;
    if target.scheme() != base_url.scheme()
        || target.host() != base_url.host()
        || target.port_or_known_default() != base_url.port_or_known_default()
        || target.username() != base_url.username()
        || target.password() != base_url.password()
    {
        return Err(ClientError::InvalidUrl(
            "request path escaped the configured hub origin".to_owned(),
        ));
    }
    if target.fragment().is_some() {
        return Err(ClientError::InvalidUrl(
            "request path must not contain a fragment".to_owned(),
        ));
    }
    target
        .as_str()
        .parse::<Uri>()
        .map_err(|e| ClientError::InvalidUrl(e.to_string()))
}

async fn read_body_bounded(
    mut body: Incoming,
    max_response_bytes: usize,
) -> Result<Vec<u8>, ClientError> {
    let mut buf = Vec::new();
    while let Some(frame_result) = body.frame().await {
        let frame = frame_result.map_err(|e| ClientError::Transport(e.to_string()))?;
        if let Ok(data) = frame.into_data() {
            let next_len = buf
                .len()
                .checked_add(data.len())
                .ok_or(ClientError::ResponseTooLarge)?;
            if next_len > max_response_bytes {
                return Err(ClientError::ResponseTooLarge);
            }
            buf.extend_from_slice(&data);
        }
    }
    Ok(buf)
}

impl HubClient {
    /// Sends a bounded raw HTTP request to the configured Hub over the client's
    /// post-quantum TLS 1.3 transport.
    ///
    /// Returns [`RawHttpResponse`] for all HTTP status codes (including 4xx and 5xx)
    /// so callers can handle cookies, 401 revalidation, and error bodies directly.
    pub async fn send_raw_request(
        &self,
        method: &str,
        path: &str,
        headers: &[RawHttpHeader],
        body: Option<&[u8]>,
        max_response_bytes: usize,
    ) -> Result<RawHttpResponse, ClientError> {
        let http_method = parse_method(method)?;
        let uri = resolve_target_url(&self.base_url, path)?;
        if !(1..=MAX_RAW_RESPONSE_BYTES).contains(&max_response_bytes) {
            return Err(ClientError::InvalidUrl(format!(
                "max_response_bytes must be between 1 and {MAX_RAW_RESPONSE_BYTES}"
            )));
        }

        let mut builder = Request::builder().method(http_method).uri(uri);
        let mut has_authorization = false;
        for header in headers {
            if header.name.contains(['\r', '\n']) || header.value.contains(['\r', '\n']) {
                return Err(ClientError::InvalidUrl(
                    "request header must not contain CR or LF".to_owned(),
                ));
            }
            let name = HeaderName::from_bytes(header.name.as_bytes())
                .map_err(|e| ClientError::InvalidUrl(format!("invalid header name: {e}")))?;
            let value = HeaderValue::from_str(&header.value)
                .map_err(|e| ClientError::InvalidUrl(format!("invalid header value: {e}")))?;
            if name == AUTHORIZATION {
                has_authorization = true;
            }
            builder = builder.header(name, value);
        }
        if !has_authorization && let Some(bearer) = self.token.as_deref() {
            let value = HeaderValue::from_str(&format!("Bearer {bearer}")).map_err(|e| {
                ClientError::InvalidUrl(format!("invalid authorization token: {e}"))
            })?;
            builder = builder.header(AUTHORIZATION, value);
        }

        let payload = match body {
            Some(bytes) => Bytes::copy_from_slice(bytes),
            None => Bytes::new(),
        };
        let req = builder
            .body(Full::new(payload))
            .map_err(|e| ClientError::Transport(e.to_string()))?;

        let resp = self
            .http
            .request(req)
            .await
            .map_err(|e| ClientError::Transport(e.to_string()))?;
        let status = resp.status().as_u16();
        let response_headers = resp
            .headers()
            .iter()
            .map(|(name, value)| RawHttpHeader {
                name: name.as_str().to_owned(),
                value: String::from_utf8_lossy(value.as_bytes()).into_owned(),
            })
            .collect();
        let response_body = read_body_bounded(resp.into_body(), max_response_bytes).await?;

        Ok(RawHttpResponse {
            status,
            headers: response_headers,
            body: response_body,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::io::{ErrorKind, Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::thread;

    use super::{MAX_RAW_RESPONSE_BYTES, RawHttpHeader};
    use crate::{ClientError, HubClient};

    struct CapturedRequest {
        method: String,
        path: String,
        headers: Vec<(String, String)>,
        body: Vec<u8>,
    }

    fn hdr(name: &str, value: &str) -> RawHttpHeader {
        RawHttpHeader {
            name: name.to_owned(),
            value: value.to_owned(),
        }
    }

    fn read_http_request(stream: &mut TcpStream) -> CapturedRequest {
        let mut raw = Vec::new();
        let mut chunk = [0_u8; 4096];
        let header_end = loop {
            let n = stream.read(&mut chunk).expect("read request headers");
            if n == 0 {
                break raw.len();
            }
            raw.extend_from_slice(&chunk[..n]);
            if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                break pos + 4;
            }
        };
        let head = String::from_utf8_lossy(&raw[..header_end]).into_owned();
        let mut lines = head.lines();
        let mut req_line = lines.next().unwrap_or_default().split_whitespace();
        let method = req_line.next().unwrap_or_default().to_owned();
        let path = req_line.next().unwrap_or_default().to_owned();
        let mut headers = Vec::new();
        let mut content_length = 0_usize;
        for line in lines {
            if let Some((name, value)) = line.split_once(':') {
                let lower = name.trim().to_ascii_lowercase();
                let val = value.trim().to_owned();
                if lower == "content-length" {
                    content_length = val.parse::<usize>().unwrap_or(0);
                }
                headers.push((lower, val));
            }
        }
        let body_start = header_end.min(raw.len());
        while raw.len().saturating_sub(body_start) < content_length {
            let n = stream.read(&mut chunk).expect("read request body");
            if n == 0 {
                break;
            }
            raw.extend_from_slice(&chunk[..n]);
        }
        let body_end = raw.len().min(body_start.saturating_add(content_length));
        CapturedRequest {
            method,
            path,
            headers,
            body: raw[body_start..body_end].to_vec(),
        }
    }

    fn spawn_raw_server<F>(
        count: usize,
        handler: F,
    ) -> (String, thread::JoinHandle<Vec<CapturedRequest>>)
    where
        F: Fn(&CapturedRequest, &mut TcpStream) + Send + Sync + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().expect("local addr");
        let handle = thread::spawn(move || {
            let mut seen = Vec::with_capacity(count);
            for _ in 0..count {
                let (mut stream, _) = listener.accept().expect("accept request");
                let req = read_http_request(&mut stream);
                handler(&req, &mut stream);
                seen.push(req);
            }
            seen
        });
        (format!("http://{addr}"), handle)
    }

    fn header_values<'a>(headers: &'a [(String, String)], name: &str) -> Vec<&'a str> {
        headers
            .iter()
            .filter(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
            .collect()
    }

    /// Risk: accepting unsupported methods, origin-escaping or protocol-relative paths,
    /// malformed headers, or unbounded limits enables SSRF, header injection, or OOM.
    #[tokio::test(flavor = "current_thread")]
    async fn rejects_invalid_methods_paths_headers_and_limits_without_network_io() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        listener.set_nonblocking(true).expect("set nonblocking");
        let addr = listener.local_addr().expect("local addr");
        let client =
            HubClient::new(&format!("http://{addr}"), Some("demo-token".to_owned())).expect("hub");

        for bad in ["", "OPTIONS", "TRACE", "CONNECT", "GET ", "GET\n", "BREW"] {
            let res = client
                .send_raw_request(bad, "/healthz", &[], None, 1024)
                .await;
            assert!(matches!(res, Err(ClientError::InvalidUrl(_))), "{bad:?}");
        }
        let bad_paths = [
            "",
            "   ",
            "//evil.example/x",
            "///evil.example/x",
            "https://evil.example/x",
            "http://127.0.0.1:1/x",
            "/\\evil.example/x",
            "\\evil.example/x",
            "http:evil.example",
            "/api/v2/nodes\r\nX-Inject: 1",
            "/api/v2/nodes\n",
            "/api/v2/nodes\0",
            "/api/v2/my nodes",
            "/api/v2/nodes#frag",
        ];
        for bad in bad_paths {
            let res = client.send_raw_request("GET", bad, &[], None, 1024).await;
            assert!(matches!(res, Err(ClientError::InvalidUrl(_))), "{bad:?}");
        }
        for bad_limit in [0, MAX_RAW_RESPONSE_BYTES + 1] {
            let res = client
                .send_raw_request("GET", "/healthz", &[], None, bad_limit)
                .await;
            assert!(matches!(res, Err(ClientError::InvalidUrl(_))));
        }
        let bad_headers = [
            hdr("", "v"),
            hdr("X Bad", "v"),
            hdr("X-Bad\r\nEvil", "v"),
            hdr("X-Test", "ok\r\nX-Evil: 1"),
            hdr("X-Test", "ok\0bad"),
        ];
        for header in bad_headers {
            let res = client
                .send_raw_request("GET", "/healthz", &[header], None, 1024)
                .await;
            assert!(matches!(res, Err(ClientError::InvalidUrl(_))));
        }
        assert!(matches!(listener.accept(), Err(err) if err.kind() == ErrorKind::WouldBlock));
    }

    /// Risk: dropping Set-Cookie or duplicating Authorization breaks session-cookie auth
    /// and caller-supplied token overrides in mobile and desktop clients.
    #[tokio::test(flavor = "current_thread")]
    async fn passes_through_headers_cookies_and_authorization_overrides() {
        let (base_url, server) = spawn_raw_server(2, |req, stream| {
            let body = if req.path == "/api/v2/session" {
                r#"{"ok":true}"#
            } else {
                "{}"
            };
            let raw = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\
                 Set-Cookie: lt_session=s2; HttpOnly; Path=/\r\n\
                 Set-Cookie: lt_csrf=c1; Path=/\r\nContent-Length: {}\r\n\
                 Connection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(raw.as_bytes());
        });

        let client = HubClient::new(&base_url, Some("default-token".to_owned())).expect("client");
        let req_headers = [hdr("Cookie", "lt_session=s1"), hdr("X-Request-Id", "req-1")];
        let resp = client
            .send_raw_request(
                "post",
                "api/v2/session",
                &req_headers,
                Some(br#"{"ping":1}"#),
                4096,
            )
            .await
            .expect("raw post response");
        assert_eq!(resp.status, 200);
        assert_eq!(resp.body, br#"{"ok":true}"#);
        let cookies: Vec<&str> = resp
            .headers
            .iter()
            .filter(|h| h.name.eq_ignore_ascii_case("set-cookie"))
            .map(|h| h.value.as_str())
            .collect();
        assert_eq!(
            cookies,
            vec!["lt_session=s2; HttpOnly; Path=/", "lt_csrf=c1; Path=/"]
        );

        let override_hdr = [hdr("authorization", "Bearer override-token")];
        let resp2 = client
            .send_raw_request("GET", "/api/v2/custom", &override_hdr, None, 4096)
            .await
            .expect("raw override response");
        assert_eq!(resp2.status, 200);

        let seen = server.join().expect("server thread");
        assert_eq!(
            (seen[0].method.as_str(), seen[0].path.as_str()),
            ("POST", "/api/v2/session")
        );
        assert_eq!(seen[0].body, br#"{"ping":1}"#);
        assert_eq!(
            header_values(&seen[0].headers, "authorization"),
            vec!["Bearer default-token"]
        );
        assert_eq!(
            header_values(&seen[0].headers, "cookie"),
            vec!["lt_session=s1"]
        );
        assert_eq!(
            header_values(&seen[0].headers, "x-request-id"),
            vec!["req-1"]
        );
        assert_eq!(
            header_values(&seen[1].headers, "authorization"),
            vec!["Bearer override-token"]
        );
    }

    /// Risk: converting 401/404 responses into transport errors prevents callers from
    /// inspecting error payloads or running cookie session revalidation.
    #[tokio::test(flavor = "current_thread")]
    async fn preserves_401_404_and_head_responses_without_error_conversion() {
        let (base_url, server) = spawn_raw_server(3, |req, stream| {
            let raw = match (req.method.as_str(), req.path.as_str()) {
                ("GET", "/api/v2/me") => {
                    let body = r#"{"error":"session expired"}"#;
                    format!(
                        "HTTP/1.1 401 Unauthorized\r\nSet-Cookie: lt_session=; Max-Age=0\r\n\
                         Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )
                }
                ("DELETE", "/api/v2/assets/missing") => {
                    let body = r#"{"error":"not found"}"#;
                    format!(
                        "HTTP/1.1 404 Not Found\r\nContent-Length: {}\r\n\
                         Connection: close\r\n\r\n{body}",
                        body.len()
                    )
                }
                ("HEAD", "/api/v2/files/archive") => {
                    "HTTP/1.1 200 OK\r\nContent-Length: 999999\r\nConnection: close\r\n\r\n"
                        .to_owned()
                }
                _ => "HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\n\r\n".to_owned(),
            };
            let _ = stream.write_all(raw.as_bytes());
        });

        let client = HubClient::new(&base_url, None).expect("client");
        let unauth = client
            .send_raw_request("GET", "/api/v2/me", &[], None, 4096)
            .await
            .expect("401 should pass through");
        assert_eq!(unauth.status, 401);
        assert_eq!(unauth.body, br#"{"error":"session expired"}"#);
        assert!(unauth.headers.iter().any(|h| h.name == "set-cookie"));

        let missing = client
            .send_raw_request("delete", "api/v2/assets/missing", &[], None, 4096)
            .await
            .expect("404 should pass through");
        assert_eq!(missing.status, 404);
        assert_eq!(missing.body, br#"{"error":"not found"}"#);

        let head = client
            .send_raw_request("Head", "/api/v2/files/archive", &[], None, 64)
            .await
            .expect("HEAD should pass through");
        assert_eq!(head.status, 200);
        assert!(head.body.is_empty());
        assert_eq!(server.join().expect("server thread").len(), 3);
    }

    /// Risk: buffering full responses before checking `max_response_bytes` allows a
    /// misbehaving or hostile server to exhaust client memory.
    #[tokio::test(flavor = "current_thread")]
    async fn enforces_streaming_response_size_limit_incrementally() {
        let (base_url, server) = spawn_raw_server(2, |req, stream| {
            let head = "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n";
            if stream.write_all(head.as_bytes()).is_err() {
                return;
            }
            if req.path == "/exact" {
                let _ = stream.write_all(b"8\r\n01234567\r\n8\r\n89abcdef\r\n0\r\n\r\n");
                return;
            }
            let payload = [b'x'; 1024];
            let chunk_header = format!("{:x}\r\n", payload.len());
            for _ in 0..64 {
                if stream.write_all(chunk_header.as_bytes()).is_err()
                    || stream.write_all(&payload).is_err()
                    || stream.write_all(b"\r\n").is_err()
                    || stream.flush().is_err()
                {
                    return;
                }
            }
            let _ = stream.write_all(b"0\r\n\r\n");
        });

        let client = HubClient::new(&base_url, None).expect("client");
        let exact = client
            .send_raw_request("GET", "/exact", &[], None, 16)
            .await
            .expect("exact limit should succeed");
        assert_eq!(exact.status, 200);
        assert_eq!(exact.body, b"0123456789abcdef");

        let too_large = client
            .send_raw_request("GET", "/overflow", &[], None, 2048)
            .await;
        assert!(matches!(too_large, Err(ClientError::ResponseTooLarge)));
        assert_eq!(server.join().expect("server thread").len(), 2);
    }
}
