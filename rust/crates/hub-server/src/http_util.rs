//! Shared HTTP error envelopes, bearer verification, JSON body parsing,
//! constant-time equality, and post-quantum HTTPS client construction for `hub-server`.

use std::future::Future;
use std::time::Duration;

use axum::Json;
use axum::body::{Body, to_bytes};
use axum::http::{HeaderMap, HeaderValue, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use http_body_util::Full;
use hyper::body::Bytes;
use hyper_rustls::{HttpsConnector, HttpsConnectorBuilder};
use hyper_util::client::legacy::Client;
use hyper_util::client::legacy::connect::HttpConnector;
use hyper_util::rt::TokioExecutor;
use labtether_hub_core::TokenRegistry;
use labtether_pq_crypto::{native_root_cert_store, pq_client_config, root_cert_store_from_pem};
use rustls::RootCertStore;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

/// Shared outbound post-quantum HTTPS client type for webhooks and push relay calls.
pub type PqHttpClient = Client<HttpsConnector<HttpConnector>, Full<Bytes>>;

/// Longest wait for work on a device before the Hub answers that it is still running.
pub const ANSWER_WITHIN: Duration = Duration::from_secs(20);

/// Most names in one sentence.
const MAX_LISTED: usize = 10;

/// Joins names for a sentence, such as "nas01, nas02 and 3 more".
pub fn listed(names: &[String]) -> String {
    let shown = names[..names.len().min(MAX_LISTED)].join(", ");
    match names.len().saturating_sub(MAX_LISTED) {
        0 => shown,
        more => format!("{shown} and {more} more"),
    }
}

/// The value of `key` in the query of a request, for keys whose values need no decoding.
pub fn query_value<'a>(uri: &'a Uri, key: &str) -> Option<&'a str> {
    let mut pairs = uri.query().unwrap_or_default().split('&');
    pairs
        .find_map(|pair| pair.split_once('=').filter(|(name, _)| *name == key))
        .map(|(_, value)| value)
}

/// Standard JSON error payload returned by Hub API sub-routers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorBody {
    pub error: String,
    /// Tells a program which refusal this is, where `error` alone is not enough.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    /// The field of the request that the refusal is about.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub field: Option<String>,
}

impl ErrorBody {
    pub fn new(error: impl Into<String>) -> Self {
        Self {
            error: error.into(),
            code: None,
            field: None,
        }
    }
}

/// Shared structured API error converted directly into an Axum HTTP response.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiError {
    status: StatusCode,
    message: String,
    no_store: bool,
    code: Option<&'static str>,
    field: Option<&'static str>,
    retry_after_secs: Option<u64>,
}

impl ApiError {
    pub fn new(status: StatusCode, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
            no_store: false,
            code: None,
            field: None,
            retry_after_secs: None,
        }
    }

    pub fn with_no_store(mut self) -> Self {
        self.no_store = true;
        self
    }

    pub fn with_code(mut self, code: &'static str) -> Self {
        self.code = Some(code);
        self
    }

    /// Names the field of the request that this is about.
    pub fn at(mut self, field: &'static str) -> Self {
        self.field = Some(field);
        self
    }

    pub fn with_retry_after(mut self, seconds: u64) -> Self {
        self.retry_after_secs = Some(seconds);
        self
    }

    pub fn unauthorized() -> Self {
        Self::new(
            StatusCode::UNAUTHORIZED,
            "This sign-in or key is not valid. Sign in again.",
        )
    }

    pub fn unauthorized_msg(message: impl Into<String>) -> Self {
        Self::new(StatusCode::UNAUTHORIZED, message)
    }

    pub fn forbidden(message: impl Into<String>) -> Self {
        Self::new(StatusCode::FORBIDDEN, message)
    }

    pub fn bad_request(message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, message)
    }

    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new(StatusCode::NOT_FOUND, message)
    }

    pub fn conflict(message: impl Into<String>) -> Self {
        Self::new(StatusCode::CONFLICT, message)
    }

    pub fn too_many_requests(message: impl Into<String>) -> Self {
        Self::new(StatusCode::TOO_MANY_REQUESTS, message)
    }

    pub fn payload_too_large(message: impl Into<String>) -> Self {
        Self::new(StatusCode::PAYLOAD_TOO_LARGE, message)
    }

    pub fn internal(message: impl Into<String>) -> Self {
        Self::new(StatusCode::INTERNAL_SERVER_ERROR, message)
    }

    pub fn unavailable(message: impl Into<String>) -> Self {
        Self::new(StatusCode::SERVICE_UNAVAILABLE, message)
    }

    pub fn bad_gateway(message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_GATEWAY, message)
    }

    pub fn gateway_timeout(message: impl Into<String>) -> Self {
        Self::new(StatusCode::GATEWAY_TIMEOUT, message)
    }

    pub fn insufficient_storage(message: impl Into<String>) -> Self {
        Self::new(StatusCode::INSUFFICIENT_STORAGE, message)
    }

    pub fn status(&self) -> StatusCode {
        self.status
    }

    pub fn message(&self) -> &str {
        &self.message
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let body = Json(ErrorBody {
            error: self.message,
            code: self.code.map(str::to_owned),
            field: self.field.map(str::to_owned),
        });
        let mut response = (self.status, body).into_response();
        let headers = response.headers_mut();
        if self.no_store {
            headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        }
        if let Some(seconds) = self.retry_after_secs {
            headers.insert(header::RETRY_AFTER, HeaderValue::from(seconds));
        }
        response
    }
}

/// Runs `work` to its end even when the client goes away.
///
/// Returns its result, or `None` when it is still running after [`ANSWER_WITHIN`].
pub async fn finish_or_continue<T: Send + 'static>(
    work: impl Future<Output = T> + Send + 'static,
) -> Result<Option<T>, ApiError> {
    finish_within(ANSWER_WITHIN, work).await
}

/// Like [`finish_or_continue`], with another `limit`.
pub async fn finish_within<T: Send + 'static>(
    limit: Duration,
    work: impl Future<Output = T> + Send + 'static,
) -> Result<Option<T>, ApiError> {
    let mut task = tokio::spawn(work);
    match tokio::time::timeout(limit, &mut task).await {
        Ok(Ok(done)) => Ok(Some(done)),
        Ok(Err(_)) => Err(ApiError::internal("The Hub could not finish this.")),
        Err(_) => Ok(None),
    }
}

/// Constant-time byte slice equality helper.
pub fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    let mut diff = a.len() ^ b.len();
    for i in 0..a.len().max(b.len()) {
        diff |= usize::from(a.get(i).copied().unwrap_or(0) ^ b.get(i).copied().unwrap_or(0));
    }
    diff == 0
}

/// Returns `prefix-` followed by 16 random hex digits.
pub fn random_id(prefix: &str) -> String {
    let mut bytes = [0_u8; 8];
    aws_lc_rs::rand::fill(&mut bytes).expect("system random generator");
    format!("{prefix}-{}", data_encoding::HEXLOWER.encode(&bytes))
}

/// Extracts a non-empty `Authorization: Bearer <token>` value without whitespace.
pub fn extract_bearer(headers: &HeaderMap) -> Option<&str> {
    headers
        .get(header::AUTHORIZATION)
        .and_then(|val| val.to_str().ok())
        .and_then(|raw| raw.strip_prefix("Bearer "))
        .filter(|s| !s.is_empty())
}

/// Validates a `Bearer` token against a [`TokenRegistry`].
pub fn require_bearer(tokens: &TokenRegistry, headers: &HeaderMap) -> Result<(), ApiError> {
    let token = extract_bearer(headers).ok_or_else(ApiError::unauthorized)?;
    tokens.verify(token).map_err(|_| ApiError::unauthorized())
}

/// Reads a bounded HTTP body and deserializes it as JSON.
pub async fn read_json_body<T: DeserializeOwned>(body: Body, limit: usize) -> Result<T, ApiError> {
    let bytes = to_bytes(body, limit)
        .await
        .map_err(|_| ApiError::payload_too_large("request body too large"))?;
    let Json(parsed) =
        Json::<T>::from_bytes(&bytes).map_err(|err| ApiError::bad_request(err.to_string()))?;
    Ok(parsed)
}

/// Reads an optional bounded HTTP body, returning `T::default()` when empty.
pub async fn read_optional_json_body<T: DeserializeOwned + Default>(
    body: Body,
    limit: usize,
) -> Result<T, ApiError> {
    let bytes = to_bytes(body, limit)
        .await
        .map_err(|_| ApiError::payload_too_large("request body too large"))?;
    if bytes.is_empty() {
        return Ok(T::default());
    }
    let Json(parsed) =
        Json::<T>::from_bytes(&bytes).map_err(|err| ApiError::bad_request(err.to_string()))?;
    Ok(parsed)
}

/// Builds a JSON response with `Cache-Control: no-store`.
pub fn no_store_json<T: Serialize>(status: StatusCode, payload: T) -> Response {
    (status, [(header::CACHE_CONTROL, "no-store")], Json(payload)).into_response()
}

/// Builds a `hyper-util` HTTPS client backed by `rustls` + `aws-lc-rs` (`X25519MLKEM768`).
pub fn build_pq_https_client(
    strict_pq: bool,
    allow_insecure_http: bool,
    ca_pem: Option<&str>,
) -> Result<PqHttpClient, String> {
    let custom_pem = ca_pem.map(str::trim).filter(|pem| !pem.is_empty());
    let roots = match custom_pem {
        Some(pem) => root_cert_store_from_pem(pem.as_bytes()).map_err(|err| err.to_string())?,
        None => match native_root_cert_store() {
            Ok(store) => store,
            Err(err) if !allow_insecure_http => return Err(err.to_string()),
            Err(_) => RootCertStore::empty(),
        },
    };
    let tls_config = pq_client_config(roots, strict_pq).map_err(|err| err.to_string())?;
    let builder = HttpsConnectorBuilder::new().with_tls_config(tls_config);
    let connector = if allow_insecure_http {
        builder.https_or_http().enable_http1().build()
    } else {
        builder.https_only().enable_http1().build()
    };
    Ok(Client::builder(TokioExecutor::new()).build(connector))
}
