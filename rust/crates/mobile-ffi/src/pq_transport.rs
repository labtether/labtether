//! Raw post-quantum HTTP transport exposed over UniFFI for iOS clients.

use labtether_client_core::{HubClient, RawHttpHeader, RawHttpResponse};
use tokio::runtime::{Builder, Runtime};

use crate::MobileError;

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct MobileHttpHeader {
    pub name: String,
    pub value: String,
}

impl From<MobileHttpHeader> for RawHttpHeader {
    fn from(value: MobileHttpHeader) -> Self {
        Self {
            name: value.name,
            value: value.value,
        }
    }
}

impl From<RawHttpHeader> for MobileHttpHeader {
    fn from(value: RawHttpHeader) -> Self {
        Self {
            name: value.name,
            value: value.value,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct MobileRawHttpResponse {
    pub status: u16,
    pub headers: Vec<MobileHttpHeader>,
    pub body: Vec<u8>,
}

impl From<RawHttpResponse> for MobileRawHttpResponse {
    fn from(value: RawHttpResponse) -> Self {
        Self {
            status: value.status,
            headers: value
                .headers
                .into_iter()
                .map(MobileHttpHeader::from)
                .collect(),
            body: value.body,
        }
    }
}

fn is_http_token_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric()
        || matches!(
            byte,
            b'!' | b'#'
                | b'$'
                | b'%'
                | b'&'
                | b'\''
                | b'*'
                | b'+'
                | b'-'
                | b'.'
                | b'^'
                | b'_'
                | b'`'
                | b'|'
                | b'~'
        )
}

fn validate_http_method(method: &str) -> Result<(), MobileError> {
    if method.is_empty() || !method.bytes().all(is_http_token_byte) {
        return Err(MobileError::InvalidUrl("invalid http method".to_owned()));
    }
    Ok(())
}

fn validate_request_path(path: &str) -> Result<(), MobileError> {
    if path.is_empty() || path.chars().any(|ch| ch.is_control() || ch.is_whitespace()) {
        return Err(MobileError::InvalidUrl(
            "request path must be non-empty and contain no whitespace or control characters"
                .to_owned(),
        ));
    }
    let path_only = path.split(['?', '#']).next().unwrap_or(path);
    if path_only.starts_with("//")
        || path_only.contains('\\')
        || path_only
            .split('/')
            .next()
            .is_some_and(|segment| segment.contains(':'))
        || path_only.split('/').any(|segment| segment == "..")
    {
        return Err(MobileError::InvalidUrl(
            "request path must stay relative to the configured hub".to_owned(),
        ));
    }
    Ok(())
}

fn build_transport(inner: HubClient) -> Result<MobilePqTransport, MobileError> {
    let runtime = Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| MobileError::Network(e.to_string()))?;
    Ok(MobilePqTransport { runtime, inner })
}

#[derive(uniffi::Object)]
pub struct MobilePqTransport {
    runtime: Runtime,
    inner: HubClient,
}

#[uniffi::export]
impl MobilePqTransport {
    #[uniffi::constructor]
    pub fn new(
        base_url: String,
        token: Option<String>,
        strict_pq: bool,
    ) -> Result<Self, MobileError> {
        let inner = HubClient::new_with_strict_pq(&base_url, token, strict_pq)?;
        build_transport(inner)
    }

    #[uniffi::constructor]
    pub fn with_ca_pem(
        base_url: String,
        token: Option<String>,
        ca_pem: Vec<u8>,
        strict_pq: bool,
    ) -> Result<Self, MobileError> {
        let inner = HubClient::with_ca_pem(&base_url, token, &ca_pem, strict_pq)?;
        build_transport(inner)
    }

    pub fn execute_raw(
        &self,
        method: String,
        path: String,
        headers: Vec<MobileHttpHeader>,
        body: Option<Vec<u8>>,
        max_bytes: u32,
    ) -> Result<MobileRawHttpResponse, MobileError> {
        validate_http_method(&method)?;
        validate_request_path(&path)?;
        let raw_headers: Vec<RawHttpHeader> =
            headers.into_iter().map(RawHttpHeader::from).collect();
        let response = self.runtime.block_on(self.inner.send_raw_request(
            &method,
            &path,
            &raw_headers,
            body.as_deref(),
            max_bytes as usize,
        ))?;
        Ok(MobileRawHttpResponse::from(response))
    }
}

#[cfg(test)]
mod tests {
    use labtether_client_core::{RawHttpHeader, RawHttpResponse};

    use super::{
        MobileHttpHeader, MobilePqTransport, MobileRawHttpResponse, validate_http_method,
        validate_request_path,
    };
    use crate::MobileError;

    /// Risk: accepting non-HTTP Hub URLs or empty/malformed CA PEM bundles would silently
    /// bypass fail-closed transport configuration instead of rejecting locally.
    #[test]
    fn constructors_reject_invalid_urls_and_ca_pem() {
        for bad_url in ["file:///etc/passwd", "http:///nodes", ""] {
            assert!(
                matches!(
                    MobilePqTransport::new(bad_url.to_owned(), None, true),
                    Err(MobileError::InvalidUrl(_))
                ),
                "expected InvalidUrl for {bad_url:?}"
            );
        }

        assert!(matches!(
            MobilePqTransport::with_ca_pem(
                "https://hub.example.test".to_owned(),
                None,
                Vec::new(),
                true,
            ),
            Err(MobileError::Network(_))
        ));
        let invalid_pem =
            b"-----BEGIN CERTIFICATE-----\nnot-valid-der\n-----END CERTIFICATE-----\n".to_vec();
        assert!(matches!(
            MobilePqTransport::with_ca_pem(
                "https://hub.example.test".to_owned(),
                None,
                invalid_pem,
                true,
            ),
            Err(MobileError::Network(_))
        ));
    }

    /// Risk: letting invalid HTTP methods or cross-origin/traversal paths reach the client
    /// would allow malformed requests or redirect bearer tokens off the configured Hub.
    #[test]
    fn execute_raw_rejects_invalid_methods_and_paths_locally() {
        let transport = MobilePqTransport::new("https://hub.example.test".to_owned(), None, true)
            .expect("valid https url constructs pq transport");

        for bad_method in ["", " ", "BAD METHOD", "GET /evil", "GET\r\n"] {
            assert!(
                matches!(
                    transport.execute_raw(
                        bad_method.to_owned(),
                        "/api/v2/nodes".to_owned(),
                        Vec::new(),
                        None,
                        4096,
                    ),
                    Err(MobileError::InvalidUrl(_))
                ),
                "expected InvalidUrl for method {bad_method:?}"
            );
        }

        for bad_path in [
            "",
            "   ",
            "https://other.example.test/api/v2/nodes",
            "http:other.example.test",
            "//other.example.test/api/v2/nodes",
            "\\\\other.example.test/api/v2/nodes",
            "/\\other.example.test/api/v2/nodes",
            "/api/v2/../admin",
            "/api/v2/nodes\r\nX-Injected: 1",
            "/api/v2/nodes bad",
        ] {
            assert!(
                matches!(
                    transport.execute_raw(
                        "GET".to_owned(),
                        bad_path.to_owned(),
                        Vec::new(),
                        None,
                        4096,
                    ),
                    Err(MobileError::InvalidUrl(_))
                ),
                "expected InvalidUrl for path {bad_path:?}"
            );
        }

        for good_method in ["GET", "POST", "PUT", "PATCH", "DELETE", "HEAD"] {
            assert!(validate_http_method(good_method).is_ok());
        }
        for good_path in [
            "/",
            "/healthz",
            "api/v2/nodes",
            "/api/v2/logs?asset_id=node-01&limit=25",
            "/api/v2/items/foo:bar",
        ] {
            assert!(validate_request_path(good_path).is_ok());
        }
    }

    /// Risk: losing status codes, headers, or body bytes across FFI conversions would corrupt
    /// raw Hub responses consumed by the iOS app.
    #[test]
    fn raw_http_conversions_preserve_fields() {
        let header = RawHttpHeader::from(MobileHttpHeader {
            name: "x-request-id".to_owned(),
            value: "req-1".to_owned(),
        });
        assert_eq!(header.name, "x-request-id");
        assert_eq!(header.value, "req-1");

        let response = MobileRawHttpResponse::from(RawHttpResponse {
            status: 201,
            headers: vec![RawHttpHeader {
                name: "content-type".to_owned(),
                value: "application/json".to_owned(),
            }],
            body: br#"{"ok":true}"#.to_vec(),
        });
        assert_eq!(response.status, 201);
        assert_eq!(
            response.headers,
            vec![MobileHttpHeader {
                name: "content-type".to_owned(),
                value: "application/json".to_owned(),
            }]
        );
        assert_eq!(response.body, br#"{"ok":true}"#);
    }
}
