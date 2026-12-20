//! Integration connectors for Home Assistant and HTTP/HTTPS web service probes.
//!
//! Both connectors build their TLS stack through `labtether-pq-crypto` and
//! `hyper-rustls` so connections prefer or enforce hybrid `X25519MLKEM768` key
//! exchange over TLS 1.3 and support custom CA PEM trust anchors.

pub mod homeassistant;
pub mod webservice;

pub use homeassistant::{
    HaApiStatus, HaEntityState, HaError, HomeAssistantClient, HomeAssistantConfig, validate_domain,
    validate_entity_id, validate_service,
};
pub use webservice::{
    ProbeConfig, ProbeError, ProbeResult, WebServiceProbe, validate_probe_target,
};

use http_body_util::Full;
use hyper::body::Bytes;
use hyper_rustls::{HttpsConnector, HttpsConnectorBuilder};
use hyper_util::client::legacy::Client;
use hyper_util::client::legacy::connect::HttpConnector;
use hyper_util::rt::TokioExecutor;
use labtether_pq_crypto::{native_root_cert_store, pq_client_config, root_cert_store_from_pem};
use rustls::RootCertStore;
use url::Url;

pub(crate) type HttpClient = Client<HttpsConnector<HttpConnector>, Full<Bytes>>;

/// Builds a Hyper HTTP/1.1 client configured with post-quantum TLS 1.3.
///
/// A non-empty `ca_pem` replaces the OS trust store and fails closed if
/// invalid. When `ca_pem` is absent or blank, OS roots are loaded; if
/// `require_roots` is `false`, an empty store is used as a fallback so plain
/// HTTP callers continue to work in minimal containers.
pub(crate) fn build_http_client(
    ca_pem: Option<&str>,
    strict_pq: bool,
    require_roots: bool,
) -> Result<HttpClient, String> {
    let custom_pem = ca_pem.map(str::trim).filter(|pem| !pem.is_empty());
    let roots = match custom_pem {
        Some(pem) => root_cert_store_from_pem(pem.as_bytes()).map_err(|err| err.to_string())?,
        None => match native_root_cert_store() {
            Ok(store) => store,
            Err(err) if require_roots => return Err(err.to_string()),
            Err(_) => RootCertStore::empty(),
        },
    };
    let tls_config = pq_client_config(roots, strict_pq).map_err(|err| err.to_string())?;
    let connector = HttpsConnectorBuilder::new()
        .with_tls_config(tls_config)
        .https_or_http()
        .enable_http1()
        .build();
    Ok(Client::builder(TokioExecutor::new()).build(connector))
}

/// Parses an HTTP or HTTPS URL and rejects hostless forms and embedded credentials.
pub(crate) fn parse_http_url(raw_url: &str) -> Result<Url, String> {
    let trimmed = raw_url.trim();
    if trimmed.is_empty() {
        return Err("url is empty".to_owned());
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("http:///") || lower.starts_with("https:///") {
        return Err("url is missing a host".to_owned());
    }
    let parsed = Url::parse(trimmed).map_err(|err| err.to_string())?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(format!(
            "unsupported scheme '{}'; only http and https are allowed",
            parsed.scheme()
        ));
    }
    if parsed.host_str().is_none() {
        return Err("url is missing a host".to_owned());
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("url must not contain embedded credentials".to_owned());
    }
    Ok(parsed)
}

/// Replaces literal occurrences of `secret` with `[REDACTED]`.
pub(crate) fn redact_secret(text: &str, secret: &str) -> String {
    if secret.is_empty() {
        return text.to_owned();
    }
    text.replace(secret, "[REDACTED]")
}

/// Decodes up to `limit` bytes as UTF-8, trimming a split trailing code point
/// when `truncated` is `true`.
pub(crate) fn decode_utf8_preview(bytes: &[u8], limit: usize, truncated: bool) -> String {
    let slice = &bytes[..bytes.len().min(limit)];
    if !truncated {
        return String::from_utf8_lossy(slice).into_owned();
    }
    match std::str::from_utf8(slice) {
        Ok(text) => text.to_owned(),
        Err(err) if err.error_len().is_none() => std::str::from_utf8(&slice[..err.valid_up_to()])
            .unwrap_or_default()
            .to_owned(),
        Err(_) => String::from_utf8_lossy(slice).into_owned(),
    }
}
