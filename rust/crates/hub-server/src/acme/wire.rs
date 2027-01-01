//! RFC 8555 ACME v2 wire models, CSR builder, and error/header helpers.

use std::fmt;
use std::time::Duration;

use http::{HeaderValue, StatusCode};
use rcgen::{CertificateParams, DistinguishedName, KeyPair, PKCS_ECDSA_P256_SHA256};
use serde::Deserialize;
use serde_json::Value;

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Directory {
    pub new_nonce: String,
    pub new_account: String,
    pub new_order: String,
}

#[derive(Debug, Deserialize)]
pub(super) struct OrderResponse {
    pub status: String,
    #[serde(default)]
    pub authorizations: Vec<String>,
    pub finalize: String,
    pub certificate: Option<String>,
}

#[derive(Debug, Deserialize)]
pub(super) struct AuthzResponse {
    pub status: String,
    #[serde(default)]
    pub challenges: Vec<ChallengeItem>,
}

#[derive(Deserialize)]
pub(super) struct ChallengeItem {
    #[serde(rename = "type")]
    pub kind: String,
    pub url: String,
    /// Not every type has one: `dns-persist-01` does not.
    #[serde(default)]
    pub token: String,
    #[serde(default)]
    pub status: String,
}

impl fmt::Debug for ChallengeItem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ChallengeItem")
            .field("kind", &self.kind)
            .field("url", &self.url)
            .field("status", &self.status)
            .field("token", &"[REDACTED]")
            .finish()
    }
}

pub(super) struct HttpAnswer {
    pub status: StatusCode,
    pub location: Option<String>,
    pub retry_after: Option<Duration>,
    pub body: Vec<u8>,
}

pub(super) fn generate_csr(domains: &[String]) -> Result<(KeyPair, Vec<u8>), String> {
    let leaf_key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256)
        .map_err(|err| format!("failed to generate ACME leaf key: {err}"))?;
    let mut params = CertificateParams::new(domains.to_vec())
        .map_err(|err| format!("failed to build ACME CSR params: {err}"))?;
    params.distinguished_name = DistinguishedName::new();
    let csr = params
        .serialize_request(&leaf_key)
        .map_err(|err| format!("failed to serialize ACME CSR: {err}"))?;
    Ok((leaf_key, csr.der().to_vec()))
}

pub(super) fn header_str(val: Option<&HeaderValue>) -> Option<String> {
    val.and_then(|v| v.to_str().ok())
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
}

pub(super) fn is_bad_nonce(resp: &HttpAnswer) -> bool {
    resp.status == StatusCode::BAD_REQUEST && is_problem(resp, "badNonce")
}

/// The server has no account for the `kid` that the Hub saved, as after a new database there.
pub(super) fn is_unknown_account(resp: &HttpAnswer) -> bool {
    !resp.status.is_success() && is_problem(resp, "accountDoesNotExist")
}

fn is_problem(resp: &HttpAnswer, name: &str) -> bool {
    serde_json::from_slice::<Value>(&resp.body)
        .ok()
        .and_then(|v| {
            let kind = v["type"].as_str()?;
            Some(kind.strip_prefix("urn:ietf:params:acme:error:")? == name)
        })
        .unwrap_or(false)
}

pub(super) fn acme_error(context: &str, resp: &HttpAnswer) -> String {
    let detail = serde_json::from_slice::<Value>(&resp.body)
        .ok()
        .and_then(|v| {
            v["detail"]
                .as_str()
                .or_else(|| v["type"].as_str())
                .map(str::to_owned)
        })
        .unwrap_or_else(|| {
            String::from_utf8_lossy(&resp.body)
                .chars()
                .take(200)
                .collect()
        });
    format!(
        "{context} (HTTP {}): {}",
        resp.status.as_u16(),
        detail.trim()
    )
}
