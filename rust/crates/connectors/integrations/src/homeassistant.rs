//! Async Home Assistant REST API client using Bearer long-lived tokens.

use std::fmt;
use std::time::Duration;

use http::header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE};
use http::{HeaderValue, Method, Request, StatusCode};
use http_body_util::{BodyExt, Full};
use hyper::body::{Bytes, Incoming};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use thiserror::Error;
use url::Url;

use crate::{HttpClient, build_http_client, decode_utf8_preview, parse_http_url, redact_secret};

/// Default request timeout for Home Assistant API calls.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(10);

/// Maximum body size accepted for GET responses (32 MiB).
pub const MAX_RESPONSE_BYTES: usize = 32 * 1024 * 1024;

/// Maximum body size accepted for service-call responses (1 MiB).
pub const MAX_ACTION_RESPONSE_BYTES: usize = 1024 * 1024;

/// Maximum accepted Bearer token length (16 KiB).
const MAX_TOKEN_BYTES: usize = 16 * 1024;

/// Maximum error snippet retained from non-2xx responses.
const MAX_ERROR_MESSAGE_BYTES: usize = 512;

/// Maximum length for domain or service path segments.
const MAX_SEGMENT_BYTES: usize = 128;

/// Maximum length for entity IDs.
const MAX_ENTITY_ID_BYTES: usize = 255;

/// Connection settings for [`HomeAssistantClient`].
#[derive(Clone, PartialEq, Eq)]
pub struct HomeAssistantConfig {
    pub base_url: String,
    pub token: String,
    pub ca_pem: Option<String>,
    pub strict_pq: bool,
    pub timeout: Duration,
}

impl HomeAssistantConfig {
    /// Creates a config with OS trust anchors, post-quantum-preferred TLS, and
    /// [`DEFAULT_TIMEOUT`].
    pub fn new(base_url: impl Into<String>, token: impl Into<String>) -> Self {
        Self {
            base_url: base_url.into(),
            token: token.into(),
            ca_pem: None,
            strict_pq: false,
            timeout: DEFAULT_TIMEOUT,
        }
    }
}

impl fmt::Debug for HomeAssistantConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HomeAssistantConfig")
            .field("base_url", &self.base_url)
            .field("token", &"[REDACTED]")
            .field("ca_pem", &self.ca_pem.as_deref().map(|_| "[PROVIDED]"))
            .field("strict_pq", &self.strict_pq)
            .field("timeout", &self.timeout)
            .finish()
    }
}

/// Errors returned by [`HomeAssistantClient`] validation, transport, and API calls.
#[derive(Debug, Error)]
pub enum HaError {
    #[error("invalid home assistant url: {0}")]
    InvalidUrl(String),
    #[error("invalid home assistant token: {0}")]
    InvalidToken(&'static str),
    #[error("invalid {field}: {reason}")]
    InvalidIdentifier {
        field: &'static str,
        reason: &'static str,
    },
    #[error("invalid service payload: {0}")]
    InvalidPayload(&'static str),
    #[error("tls configuration failed: {0}")]
    Tls(String),
    #[error("request timed out")]
    Timeout,
    #[error("transport failure: {0}")]
    Transport(String),
    #[error("authentication failed ({status}): {message}")]
    Unauthorized { status: u16, message: String },
    #[error("home assistant api returned {status}: {message}")]
    HttpStatus { status: u16, message: String },
    #[error("response exceeded {limit_bytes} byte limit")]
    ResponseTooLarge { limit_bytes: usize },
    #[error("invalid json payload: {0}")]
    Decode(#[from] serde_json::Error),
}

/// Response body returned by `GET /api/`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HaApiStatus {
    pub message: String,
}

/// Entity state object returned by `/api/states` and `/api/services`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HaEntityState {
    pub entity_id: String,
    pub state: String,
    #[serde(default)]
    pub attributes: Map<String, Value>,
    #[serde(default)]
    pub last_changed: Option<String>,
    #[serde(default)]
    pub last_updated: Option<String>,
}

/// HTTP/HTTPS client for the Home Assistant REST API.
#[derive(Clone)]
pub struct HomeAssistantClient {
    base_url: Url,
    endpoint_prefix: String,
    token: String,
    auth_header: HeaderValue,
    strict_pq: bool,
    timeout: Duration,
    http: HttpClient,
}

impl fmt::Debug for HomeAssistantClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HomeAssistantClient")
            .field("base_url", &self.base_url.as_str())
            .field("token", &"[REDACTED]")
            .field("strict_pq", &self.strict_pq)
            .field("timeout", &self.timeout)
            .finish()
    }
}

impl HomeAssistantClient {
    /// Creates a Home Assistant client backed by post-quantum TLS 1.3
    /// (`X25519MLKEM768` preferred, or required when `config.strict_pq` is `true`).
    pub fn new(config: HomeAssistantConfig) -> Result<Self, HaError> {
        let base_url = parse_base_url(&config.base_url)?;
        let token = validate_token(&config.token)?.to_owned();
        let mut auth_header = HeaderValue::from_str(&format!("Bearer {token}"))
            .map_err(|_| HaError::InvalidToken("token contains invalid header characters"))?;
        auth_header.set_sensitive(true);

        let require_roots = base_url.scheme() == "https";
        let http = build_http_client(config.ca_pem.as_deref(), config.strict_pq, require_roots)
            .map_err(HaError::Tls)?;
        let endpoint_prefix = base_url.as_str().trim_end_matches('/').to_owned();
        let timeout = if config.timeout.is_zero() {
            DEFAULT_TIMEOUT
        } else {
            config.timeout
        };

        Ok(Self {
            base_url,
            endpoint_prefix,
            token,
            auth_header,
            strict_pq: config.strict_pq,
            timeout,
            http,
        })
    }

    pub fn base_url(&self) -> &Url {
        &self.base_url
    }

    /// Calls `GET /api/` to check API availability and authentication.
    pub async fn api_status(&self) -> Result<HaApiStatus, HaError> {
        self.send_json(Method::GET, "/api/", None, MAX_RESPONSE_BYTES)
            .await
    }

    /// Calls `GET /api/states` and returns all entity states.
    pub async fn list_states(&self) -> Result<Vec<HaEntityState>, HaError> {
        self.send_json(Method::GET, "/api/states", None, MAX_RESPONSE_BYTES)
            .await
    }

    /// Validates `entity_id` and calls `GET /api/states/{entity_id}`.
    pub async fn get_state(&self, entity_id: &str) -> Result<HaEntityState, HaError> {
        let entity_id = validate_entity_id(entity_id)?;
        let path = format!("/api/states/{entity_id}");
        self.send_json(Method::GET, &path, None, MAX_RESPONSE_BYTES)
            .await
    }

    /// Validates `domain` and `service`, then calls
    /// `POST /api/services/{domain}/{service}` with a JSON object body.
    pub async fn call_service(
        &self,
        domain: &str,
        service: &str,
        data: Option<&Value>,
    ) -> Result<Vec<HaEntityState>, HaError> {
        let domain = validate_domain(domain)?;
        let service = validate_service(service)?;
        let payload = match data {
            Some(value) if value.is_object() => Bytes::from(serde_json::to_vec(value)?),
            Some(_) => {
                return Err(HaError::InvalidPayload(
                    "service data must be a JSON object",
                ));
            }
            None => Bytes::from_static(b"{}"),
        };
        let path = format!("/api/services/{domain}/{service}");
        self.send_json(
            Method::POST,
            &path,
            Some(payload),
            MAX_ACTION_RESPONSE_BYTES,
        )
        .await
    }

    async fn send_json<T: DeserializeOwned>(
        &self,
        method: Method,
        path: &str,
        body: Option<Bytes>,
        max_bytes: usize,
    ) -> Result<T, HaError> {
        let uri = format!("{}{}", self.endpoint_prefix, path);
        let mut builder = Request::builder()
            .method(method)
            .uri(&uri)
            .header(ACCEPT, "application/json")
            .header(AUTHORIZATION, self.auth_header.clone());
        let payload = match body {
            Some(bytes) => {
                builder = builder.header(CONTENT_TYPE, "application/json");
                bytes
            }
            None => Bytes::new(),
        };
        let req = builder
            .body(Full::new(payload))
            .map_err(|err| HaError::Transport(redact_secret(&err.to_string(), &self.token)))?;

        let (status, raw_body) = tokio::time::timeout(self.timeout, async {
            let resp =
                self.http.request(req).await.map_err(|err| {
                    HaError::Transport(redact_secret(&err.to_string(), &self.token))
                })?;
            let status = resp.status();
            let raw_body = read_body_bounded(resp.into_body(), max_bytes, &self.token).await?;
            Ok::<_, HaError>((status, raw_body))
        })
        .await
        .map_err(|_| HaError::Timeout)??;

        if status == StatusCode::UNAUTHORIZED || status == StatusCode::FORBIDDEN {
            return Err(HaError::Unauthorized {
                status: status.as_u16(),
                message: self.format_error_message(&raw_body),
            });
        }
        if !status.is_success() {
            return Err(HaError::HttpStatus {
                status: status.as_u16(),
                message: self.format_error_message(&raw_body),
            });
        }
        Ok(serde_json::from_slice(&raw_body)?)
    }

    fn format_error_message(&self, body: &[u8]) -> String {
        let truncated = body.len() > MAX_ERROR_MESSAGE_BYTES;
        let preview = decode_utf8_preview(body, MAX_ERROR_MESSAGE_BYTES, truncated);
        redact_secret(preview.trim(), &self.token)
    }
}

/// Validates a Home Assistant service domain segment (`[a-z0-9_]+`).
pub fn validate_domain(domain: &str) -> Result<&str, HaError> {
    validate_path_segment("domain", domain, MAX_SEGMENT_BYTES)
}

/// Validates a Home Assistant service name segment (`[a-z0-9_]+`).
pub fn validate_service(service: &str) -> Result<&str, HaError> {
    validate_path_segment("service", service, MAX_SEGMENT_BYTES)
}

/// Validates a Home Assistant entity ID (`<domain>.<object_id>` with `[a-z0-9_]+` parts).
pub fn validate_entity_id(entity_id: &str) -> Result<&str, HaError> {
    if entity_id.is_empty() {
        return Err(HaError::InvalidIdentifier {
            field: "entity_id",
            reason: "must not be empty",
        });
    }
    if entity_id.len() > MAX_ENTITY_ID_BYTES {
        return Err(HaError::InvalidIdentifier {
            field: "entity_id",
            reason: "exceeds length limit",
        });
    }
    if entity_id.contains("..") {
        return Err(HaError::InvalidIdentifier {
            field: "entity_id",
            reason: "must not contain '..'",
        });
    }
    let Some((domain, object_id)) = entity_id.split_once('.') else {
        return Err(HaError::InvalidIdentifier {
            field: "entity_id",
            reason: "must use domain.object_id format",
        });
    };
    if object_id.contains('.') {
        return Err(HaError::InvalidIdentifier {
            field: "entity_id",
            reason: "must contain exactly one '.'",
        });
    }
    validate_path_segment("entity_id", domain, MAX_ENTITY_ID_BYTES)?;
    validate_path_segment("entity_id", object_id, MAX_ENTITY_ID_BYTES)?;
    Ok(entity_id)
}

fn validate_path_segment<'a>(
    field: &'static str,
    value: &'a str,
    max_bytes: usize,
) -> Result<&'a str, HaError> {
    if value.is_empty() {
        return Err(HaError::InvalidIdentifier {
            field,
            reason: "must not be empty",
        });
    }
    if value.len() > max_bytes {
        return Err(HaError::InvalidIdentifier {
            field,
            reason: "exceeds length limit",
        });
    }
    if value.contains('/') || value.contains('\\') || value.contains("..") {
        return Err(HaError::InvalidIdentifier {
            field,
            reason: "must not contain '/', '\\', or '..'",
        });
    }
    if value.chars().any(char::is_whitespace) {
        return Err(HaError::InvalidIdentifier {
            field,
            reason: "must not contain whitespace",
        });
    }
    if !value
        .bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
    {
        return Err(HaError::InvalidIdentifier {
            field,
            reason: "may contain only lowercase ASCII letters, digits, and '_'",
        });
    }
    Ok(value)
}

fn parse_base_url(raw: &str) -> Result<Url, HaError> {
    let parsed = parse_http_url(raw).map_err(HaError::InvalidUrl)?;
    if parsed.query().is_some() || parsed.fragment().is_some() {
        return Err(HaError::InvalidUrl(
            "base url must not include query parameters or fragments".to_owned(),
        ));
    }
    Ok(parsed)
}

fn validate_token(raw: &str) -> Result<&str, HaError> {
    let token = raw.trim();
    if token.is_empty() {
        return Err(HaError::InvalidToken("token is empty"));
    }
    if token.len() > MAX_TOKEN_BYTES {
        return Err(HaError::InvalidToken("token exceeds size limit"));
    }
    if !token.bytes().all(|b| (0x21..=0x7e).contains(&b)) {
        return Err(HaError::InvalidToken(
            "token must contain only printable ASCII non-whitespace characters",
        ));
    }
    Ok(token)
}

async fn read_body_bounded(
    mut body: Incoming,
    limit_bytes: usize,
    secret: &str,
) -> Result<Vec<u8>, HaError> {
    let mut out = Vec::new();
    while let Some(frame_result) = body.frame().await {
        let frame = frame_result
            .map_err(|err| HaError::Transport(redact_secret(&err.to_string(), secret)))?;
        if let Ok(chunk) = frame.into_data() {
            if out.len().saturating_add(chunk.len()) > limit_bytes {
                return Err(HaError::ResponseTooLarge { limit_bytes });
            }
            out.extend_from_slice(&chunk);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::{
        HaError, HomeAssistantClient, HomeAssistantConfig, validate_domain, validate_entity_id,
        validate_service,
    };

    /// Risk: path separators, traversal sequences, or whitespace in Home Assistant
    /// identifiers could reach unintended API routes or corrupt requests.
    #[test]
    fn identifier_validation_rejects_traversal_and_whitespace() {
        assert_eq!(
            validate_entity_id("switch.desk_lamp").unwrap(),
            "switch.desk_lamp"
        );
        assert_eq!(validate_domain("light").unwrap(), "light");
        assert_eq!(validate_service("turn_on").unwrap(), "turn_on");

        for bad in [
            "",
            "switch",
            "switch.desk.lamp",
            "switch/desk_lamp",
            "../secrets",
            "switch..desk_lamp",
            "switch.desk lamp",
            " switch.desk_lamp",
            "switch.desk_lamp\n",
            "Switch.desk_lamp",
            "switch.desk_lamp?x=1",
        ] {
            assert!(
                matches!(
                    validate_entity_id(bad),
                    Err(HaError::InvalidIdentifier { .. })
                ),
                "expected entity_id '{bad}' to be rejected"
            );
        }

        for bad in ["", "a/b", "a..b", "a\\b", "turn on", "turn_on ", "TurnOn"] {
            assert!(validate_domain(bad).is_err(), "domain '{bad}' should fail");
            assert!(
                validate_service(bad).is_err(),
                "service '{bad}' should fail"
            );
        }
    }

    /// Risk: Debug formatting could leak long-lived Home Assistant bearer tokens into logs.
    #[test]
    fn debug_output_redacts_token() {
        let secret = "ha-long-lived-secret-token";
        let config = HomeAssistantConfig::new("https://ha01.example.test", secret);
        assert!(!format!("{config:?}").contains(secret));
        assert!(format!("{config:?}").contains("[REDACTED]"));

        let client = HomeAssistantClient::new(config).expect("valid config");
        assert!(!format!("{client:?}").contains(secret));
        assert!(format!("{client:?}").contains("[REDACTED]"));
    }

    /// Risk: non-HTTP schemes, embedded credentials, query strings, or whitespace tokens
    /// could produce malformed client configs or header injection.
    #[test]
    fn client_rejects_bad_urls_and_tokens() {
        assert!(matches!(
            HomeAssistantClient::new(HomeAssistantConfig::new("file:///etc/passwd", "tok")),
            Err(HaError::InvalidUrl(_))
        ));
        assert!(matches!(
            HomeAssistantClient::new(HomeAssistantConfig::new("https:///api/", "tok")),
            Err(HaError::InvalidUrl(_))
        ));
        assert!(matches!(
            HomeAssistantClient::new(HomeAssistantConfig::new(
                "https://u:p@ha01.example.test",
                "tok"
            )),
            Err(HaError::InvalidUrl(_))
        ));
        assert!(matches!(
            HomeAssistantClient::new(HomeAssistantConfig::new(
                "https://ha01.example.test?token=1",
                "tok"
            )),
            Err(HaError::InvalidUrl(_))
        ));
        assert!(matches!(
            HomeAssistantClient::new(HomeAssistantConfig::new("http://192.0.2.50:8123", "   ")),
            Err(HaError::InvalidToken(_))
        ));
        assert!(matches!(
            HomeAssistantClient::new(HomeAssistantConfig::new(
                "http://192.0.2.50:8123",
                "bad\ntoken"
            )),
            Err(HaError::InvalidToken(_))
        ));
    }
}
