//! Shared HTTP error envelopes, bearer verification, JSON body parsing,
//! constant-time equality, and post-quantum HTTPS client construction for `hub-server`.

use axum::Json;
use axum::body::{Body, to_bytes};
use axum::http::{HeaderMap, StatusCode, header};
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

/// Standard JSON error payload returned by Hub API sub-routers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorBody {
    pub error: String,
}

/// Shared structured API error converted directly into an Axum HTTP response.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiError {
    status: StatusCode,
    message: String,
    no_store: bool,
}

impl ApiError {
    pub fn new(status: StatusCode, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
            no_store: false,
        }
    }

    pub fn with_no_store(mut self) -> Self {
        self.no_store = true;
        self
    }

    pub fn unauthorized() -> Self {
        Self::new(StatusCode::UNAUTHORIZED, "valid bearer token required")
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

    pub fn gateway_timeout(message: impl Into<String>) -> Self {
        Self::new(StatusCode::GATEWAY_TIMEOUT, message)
    }

    pub fn insufficient_storage(message: impl Into<String>) -> Self {
        Self::new(StatusCode::INSUFFICIENT_STORAGE, message)
    }

    pub fn status(&self) -> StatusCode {
        self.status
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let body = Json(ErrorBody {
            error: self.message,
        });
        if self.no_store {
            (self.status, [(header::CACHE_CONTROL, "no-store")], body).into_response()
        } else {
            (self.status, body).into_response()
        }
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
