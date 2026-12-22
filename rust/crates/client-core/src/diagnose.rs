//! Finds out why a Hub cannot be reached, so that an app can say what to do about it.

#[cfg(not(target_family = "wasm"))]
use std::error::Error;
#[cfg(not(target_family = "wasm"))]
use std::io;

#[cfg(not(target_family = "wasm"))]
use http::{Method, Request};

use crate::HubClient;

/// Why a request never got an answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransportFailure {
    /// Nothing answered at the address.
    NoAnswer,
    /// The certificate is not signed by an authority this client trusts, or is not valid.
    UntrustedCertificate,
    /// The server offers no key exchange this client accepts.
    NoSharedKeyExchange,
    /// Something answered without TLS.
    NotTls,
}

#[cfg(target_family = "wasm")]
impl HubClient {
    /// A browser does not tell a page why there was no answer.
    pub async fn diagnose(&self) -> Option<TransportFailure> {
        Some(TransportFailure::NoAnswer)
    }
}

#[cfg(not(target_family = "wasm"))]
impl HubClient {
    /// Connects once more and reports what goes wrong. `None` means that it worked this time.
    pub async fn diagnose(&self) -> Option<TransportFailure> {
        let target = self.base_url.join("healthz").ok()?;
        let request = Request::builder()
            .method(Method::GET)
            .uri(target.as_str())
            .body(Vec::new())
            .ok()?;
        let error = self.http.start(request).await.err()?;
        Some(tls_error(&error).map_or(TransportFailure::NoAnswer, classify))
    }
}

#[cfg(not(target_family = "wasm"))]
fn classify(error: &rustls::Error) -> TransportFailure {
    match error {
        rustls::Error::InvalidCertificate(_) | rustls::Error::NoCertificatesPresented => {
            TransportFailure::UntrustedCertificate
        }
        rustls::Error::PeerIncompatible(_) | rustls::Error::AlertReceived(_) => {
            TransportFailure::NoSharedKeyExchange
        }
        rustls::Error::InvalidMessage(_) => TransportFailure::NotTls,
        _ => TransportFailure::NoAnswer,
    }
}

/// Finds the TLS error behind a failed request.
#[cfg(not(target_family = "wasm"))]
pub fn tls_error<'a>(error: &'a (dyn Error + 'static)) -> Option<&'a rustls::Error> {
    let mut current = Some(error);
    while let Some(error) = current {
        if let Some(tls) = error.downcast_ref::<rustls::Error>() {
            return Some(tls);
        }
        // `io::Error::source` skips the error it wraps.
        current = match error
            .downcast_ref::<io::Error>()
            .and_then(io::Error::get_ref)
        {
            Some(inner) => Some(inner),
            None => error.source(),
        };
    }
    None
}
