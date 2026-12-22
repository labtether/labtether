//! Gets the Hub's CA certificate for a device that does not trust it yet.
//!
//! The person setting up the device has the CA's SHA-256 fingerprint from the
//! Hub's log or the desktop app. The certificate is downloaded over a
//! connection that proves nothing about the Hub, so only the one certificate
//! with that fingerprint is returned; anything else in the answer is dropped.

use std::sync::Arc;
use std::time::Duration;

use data_encoding::{BASE64, HEXLOWER};
use http::{Request, StatusCode, Uri, header};
use http_body_util::{BodyExt, Empty, Limited};
use hyper::body::Bytes;
use hyper_util::rt::TokioIo;
use rustls::ClientConfig;
use rustls::pki_types::CertificateDer;
use rustls::pki_types::pem::PemObject;
use sha2::{Digest, Sha256};

use crate::net::{self, DialError, Endpoint};
use crate::tls::AcceptAnyCertificate;

const CA_PATH: &str = "/api/v1/ca.crt";
const MAX_CA_BYTES: usize = 64 * 1024;
const TIMEOUT: Duration = Duration::from_secs(15);

/// Reads a SHA-256 fingerprint typed or pasted by a person: 64 hex digits,
/// with or without spaces, colons, dashes or a `sha256:` prefix.
pub fn parse_fingerprint(raw: &str) -> Result<[u8; 32], String> {
    let lower = raw.trim().to_ascii_lowercase();
    let digits: String = lower
        .strip_prefix("sha256:")
        .unwrap_or(&lower)
        .chars()
        .filter(|c| !c.is_whitespace() && !matches!(c, ':' | '-'))
        .collect();
    HEXLOWER
        .decode(digits.as_bytes())
        .ok()
        .and_then(|bytes| bytes.try_into().ok())
        .ok_or_else(|| {
            "The CA fingerprint must be 64 hexadecimal digits, as printed in the Hub's log."
                .to_owned()
        })
}

/// Downloads the Hub's CA from `hub_url` and returns it as PEM when its
/// fingerprint is `fingerprint`. Errors are sentences for the person.
pub async fn fetch(
    hub_url: &str,
    fingerprint: [u8; 32],
    strict_pq: bool,
) -> Result<String, String> {
    let uri: Uri = hub_url
        .trim()
        .parse()
        .map_err(|_| format!("{hub_url} is not a valid address."))?;
    let endpoint =
        Endpoint::from_uri(&uri).map_err(|_| format!("{hub_url} is not a valid address."))?;
    let hub = uri
        .authority()
        .map(|authority| authority.as_str().to_owned())
        .unwrap_or_default();
    if !endpoint.secure {
        return Err(format!("{hub_url} must start with https://."));
    }
    let body = tokio::time::timeout(TIMEOUT, download(&endpoint, &hub, strict_pq))
        .await
        .map_err(|_| format!("No answer from {hub}."))??;
    matching_certificate(&body, fingerprint).ok_or_else(|| {
        format!(
            "The CA certificate from {hub} has another fingerprint. Compare it with the Hub's log. Nothing was saved."
        )
    })
}

async fn download(endpoint: &Endpoint, hub: &str, strict_pq: bool) -> Result<Bytes, String> {
    let tls = unverified_config(strict_pq).map_err(|err| format!("TLS setup failed: {err}"))?;
    let stream = net::dial(endpoint, &tls).await.map_err(|err| match err {
        DialError::Tls(detail) => format!("Could not open a secure connection to {hub}: {detail}"),
        _ => format!("No answer from {hub}."),
    })?;
    let not_a_hub = || format!("{hub} is not a LabTether Hub.");
    let (mut sender, connection) =
        hyper::client::conn::http1::handshake::<_, Empty<Bytes>>(TokioIo::new(stream))
            .await
            .map_err(|_| not_a_hub())?;
    let driver = tokio::spawn(async move {
        let _ = connection.await;
    });
    let request = Request::get(CA_PATH)
        .header(header::HOST, hub)
        .header(header::USER_AGENT, "labtether-agent")
        .body(Empty::new())
        .map_err(|_| not_a_hub())?;
    let result = async {
        let response = sender
            .send_request(request)
            .await
            .map_err(|_| not_a_hub())?;
        match response.status() {
            StatusCode::OK => {}
            StatusCode::NOT_FOUND => {
                return Err(format!("{hub} has no CA certificate to download."));
            }
            _ => return Err(not_a_hub()),
        }
        Limited::new(response.into_body(), MAX_CA_BYTES)
            .collect()
            .await
            .map(|body| body.to_bytes())
            .map_err(|_| not_a_hub())
    }
    .await;
    driver.abort();
    result
}

fn unverified_config(strict_pq: bool) -> Result<Arc<ClientConfig>, rustls::Error> {
    let provider = if strict_pq {
        labtether_pq_crypto::pq_strict_crypto_provider()
    } else {
        labtether_pq_crypto::pq_crypto_provider()
    };
    let algorithms = provider.signature_verification_algorithms;
    let config = ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(AcceptAnyCertificate { algorithms }))
        .with_no_client_auth();
    Ok(Arc::new(config))
}

fn matching_certificate(pem: &[u8], fingerprint: [u8; 32]) -> Option<String> {
    CertificateDer::pem_slice_iter(pem)
        .filter_map(Result::ok)
        .find(|cert| <[u8; 32]>::from(Sha256::digest(cert.as_ref())) == fingerprint)
        .map(|cert| {
            let mut text = String::from("-----BEGIN CERTIFICATE-----\n");
            let encoded = BASE64.encode(cert.as_ref());
            for start in (0..encoded.len()).step_by(64) {
                text.push_str(&encoded[start..encoded.len().min(start + 64)]);
                text.push('\n');
            }
            text.push_str("-----END CERTIFICATE-----\n");
            text
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Risk: a machine between the device and the Hub answers with the real CA
    /// plus its own. Saving the whole answer would make the device trust both.
    #[test]
    fn keeps_only_the_certificate_with_the_given_fingerprint() {
        let cert = |common: &str| {
            let key = rcgen::KeyPair::generate().unwrap();
            rcgen::CertificateParams::new(vec![common.to_owned()])
                .unwrap()
                .self_signed(&key)
                .unwrap()
        };
        let (real, planted) = (cert("hub.example.test"), cert("other.example.test"));
        let hex = HEXLOWER.encode(&Sha256::digest(real.der()));
        let grouped = format!("SHA256:{} {}", hex[..32].to_uppercase(), &hex[32..]);
        let fingerprint = parse_fingerprint(&grouped).unwrap();

        let answer = format!("{}{}", planted.pem(), real.pem());
        let kept = matching_certificate(answer.as_bytes(), fingerprint).unwrap();
        let kept: Vec<_> = CertificateDer::pem_slice_iter(kept.as_bytes())
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(kept, [real.der().clone()]);

        assert!(matching_certificate(planted.pem().as_bytes(), fingerprint).is_none());
        assert!(parse_fingerprint("ab12").is_err());
    }
}
