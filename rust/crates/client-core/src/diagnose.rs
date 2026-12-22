//! Finds out why a Hub cannot be reached, so that an app can say what to do about it.

use std::error::Error;
use std::io;

use http::{Method, Request};
use http_body_util::Full;
use hyper::body::Bytes;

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

impl HubClient {
    /// Connects once more and reports what goes wrong. `None` means that it worked this time.
    pub async fn diagnose(&self) -> Option<TransportFailure> {
        let target = self.base_url.join("healthz").ok()?;
        let request = Request::builder()
            .method(Method::GET)
            .uri(target.as_str())
            .body(Full::new(Bytes::new()))
            .ok()?;
        let error = self.http.request(request).await.err()?;
        Some(tls_error(&error).map_or(TransportFailure::NoAnswer, classify))
    }
}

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
