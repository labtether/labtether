//! Runtime abstractions and request/response types shared by the Workers WASM adapter
//! and native tests.
//!
//! Secret-bearing structs intentionally omit `#[derive(Debug)]` so tokens, keys,
//! and HMAC secrets cannot be printed accidentally.

use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;

/// Heap-allocated future without a `Send` bound so single-threaded WASM `JsFuture`
/// adapters and native test runtimes share the same trait.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + 'a>>;

/// Environment variables and secrets supplied by the Cloudflare Worker runtime.
#[derive(Clone, Default)]
pub struct Env {
    pub apns_topic: Option<String>,
    pub apns_team_id: Option<String>,
    pub apns_key_id: Option<String>,
    pub apns_private_key: Option<String>,
    pub apns_egress_origin: Option<String>,
    pub apns_egress_secret: Option<String>,
}

/// Incoming HTTP request metadata (all header names lowercased).
#[derive(Clone)]
pub struct IncomingRequest {
    pub method: String,
    pub url: String,
    pub headers: BTreeMap<String, String>,
}

impl IncomingRequest {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .get(&name.to_ascii_lowercase())
            .map(String::as_str)
    }
}

/// Outcome of reading a bounded request body stream.
#[derive(Clone, PartialEq, Eq)]
pub enum BodyRead {
    Bytes(Vec<u8>),
    TooLarge,
}

/// Streaming bounded request body reader.
///
/// The reader must stop and cancel the underlying stream as soon as `max_bytes`
/// is exceeded rather than buffering an unbounded payload in memory.
pub trait BodyReader {
    fn read_bounded(&self, max_bytes: usize) -> BoxFuture<'_, Result<BodyRead, String>>;
}

/// Simple in-memory body reader for requests whose bytes are already materialized.
#[derive(Clone)]
pub struct SliceBody(pub Vec<u8>);

impl BodyReader for SliceBody {
    fn read_bounded(&self, max_bytes: usize) -> BoxFuture<'_, Result<BodyRead, String>> {
        let result = if self.0.len() > max_bytes {
            BodyRead::TooLarge
        } else {
            BodyRead::Bytes(self.0.clone())
        };
        Box::pin(async move { Ok(result) })
    }
}

/// Outbound HTTP request sent to APNs or the signed internal egress endpoint.
#[derive(Clone)]
pub struct OutboundRequest {
    pub url: String,
    pub method: String,
    pub headers: BTreeMap<String, String>,
    pub body: String,
    pub timeout_ms: u64,
}

/// Outbound HTTP response returned by APNs or the internal egress endpoint.
#[derive(Clone)]
pub struct OutboundResponse {
    pub status: u16,
    pub headers: BTreeMap<String, String>,
    pub body: String,
}

impl OutboundResponse {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .get(&name.to_ascii_lowercase())
            .map(String::as_str)
    }
}

/// HTTP response produced by the relay.
#[derive(Clone, PartialEq, Eq)]
pub struct RelayResponse {
    pub status: u16,
    pub headers: BTreeMap<String, String>,
    pub body: Option<String>,
}

impl RelayResponse {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .get(&name.to_ascii_lowercase())
            .map(String::as_str)
    }
}

/// Rate limiter binding selected per route.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LimiterKind {
    Register,
    PushIp,
    PushRegistration,
}

/// Platform capabilities provided by Cloudflare Workers (WASM) or test doubles (native).
pub trait RelayRuntime {
    fn now_ms(&self) -> i64;
    fn random_bytes(&self, out: &mut [u8]) -> Result<(), String>;
    fn kv_get(&self, key: &str) -> BoxFuture<'_, Result<Option<String>, String>>;
    fn kv_put(
        &self,
        key: &str,
        value: &str,
        expiration_ttl: u64,
    ) -> BoxFuture<'_, Result<(), String>>;
    fn kv_delete(&self, key: &str) -> BoxFuture<'_, Result<(), String>>;
    /// Returns `Ok(None)` when the limiter binding is missing (fail closed with `503`),
    /// `Ok(Some(true))` when allowed, or `Ok(Some(false))` when rate limited (`429`).
    fn rate_limit(
        &self,
        limiter: LimiterKind,
        key: &str,
    ) -> BoxFuture<'_, Result<Option<bool>, String>>;
    /// Signs `signing_input` with P-256 ECDSA + SHA-256 from PKCS#8 DER and returns the
    /// raw 64-byte `r || s` signature required by JWS ES256.
    fn sign_es256<'a>(
        &'a self,
        pkcs8_der: &'a [u8],
        signing_input: &'a [u8],
    ) -> BoxFuture<'a, Result<Vec<u8>, String>>;
    fn fetch_outbound(
        &self,
        req: OutboundRequest,
    ) -> BoxFuture<'_, Result<OutboundResponse, String>>;
    /// Schedules a best-effort background registration TTL refresh (`ctx.waitUntil`).
    fn wait_until_refresh(&self, key: String, value: String, expiration_ttl: u64);
    /// Logs a fixed static diagnostic message (never tokens, ids, payloads, or upstream text).
    fn log_error(&self, message: &'static str);
}
